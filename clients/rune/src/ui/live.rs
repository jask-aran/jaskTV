//! Live TV: Sport (the week's games), TV (what's on your channels) and the Guide, a timeline of every channel with
//! one horizontal offset for the ruler and the rows and a frozen station column. This file holds the guide and what
//! the pages share; the other pages are in `live/`.
use super::*;
use crate::{t, tf};
use serde::Deserialize;
use std::collections::HashMap;

mod browse;
mod feed;
mod found;
mod month;
mod parts;
mod player;
mod preview;
mod season;
pub(crate) mod sport;
mod streams;
mod whatson;

use feed::*;

/// "Sunday 26 Dec, 12:00 pm", here.
pub(crate) fn when(t: i64) -> String { let day = day_of(t); tf!("live.when", "weekday" => weekday(day), "date" => date_short(day), "time" => clock(t)) }
pub(crate) use found::{found_channel, found_game, found_width, FoundChannel, FoundGame};
// By name: the library has a Card too, and two globs with one name are neither.
use feed::Card;
use parts::*;
pub(crate) use parts::{image as picture, there as pictured, header_tabs, read_logo, tabs, LOGO_EDGE};
pub(crate) use player::{moving_on, on_now_open, opening, player_strip, recorded, from_start, changes, player_title, ways_out};
pub(crate) use streams::Offer;
pub(super) use streams::sheet;
use streams::{holds, menu, open_menu, Choice, Sheet};
use std::time::Duration;

const MIN: i64 = 60_000;
const DAY: i64 = 1440 * MIN;
const ROW: f32 = 72.0;
/// The guide's channel column, narrower on a phone so the programmes get most of the screen.
fn tile(p: Page) -> f32 { if p.phone() { 142.0 } else { 210.0 } }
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
    /// Its country and kind: a place in `Window::groups`, once core has sorted the streams.
    #[serde(default)]
    group: Option<usize>,
    /// It is a line between channels, not one of them (`is_header`).
    #[serde(skip)]
    header: bool,
}

/// Every stream and what's on it: the guide's. The other pages have small answers of their own (`feed`).
#[derive(Default, Deserialize)]
struct Window {
    channels: Vec<Channel>,
    /// (country, kind) of the streams.
    #[serde(default)]
    groups: Vec<(String, Genre)>,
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
    /// Every category's name.
    #[serde(skip)]
    categories: std::collections::BTreeSet<String>,
}

/// The window as it comes, with what is worked out over every stream done where it is read, off the UI's thread.
struct Whole(Window);

impl<'de> Deserialize<'de> for Whole {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut w = Window::deserialize(d)?;
        for c in &mut w.channels {
            c.header = is_header(&c.name);
            if !w.categories.contains(&c.category) { w.categories.insert(c.category.clone()); }
        }
        Ok(Self(w))
    }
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

impl Window {
    fn region(&self, c: &Channel) -> &str { c.group.and_then(|g| self.groups.get(g)).map_or("", |g| &g.0) }
    fn genre(&self, c: &Channel) -> Genre { c.group.and_then(|g| self.groups.get(g)).map_or(Genre::Other, |g| g.1) }
}

impl Group {
    fn title(&self) -> String {
        match self {
            Self::All => t!("All channels").to_owned(),
            Self::MyTv => t!("My TV").to_owned(),
            Self::Favourites => t!("Favourites").to_owned(),
            Self::Sports => t!("Sports & events").to_owned(),
            Self::Genre(genre) => genre.label().to_owned(),
            Self::Region(region) => region_name(region),
            Self::Category(name) => name.clone(),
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

/// How much of the calendar the Sport tab shows.
#[derive(Clone, Copy, Default, PartialEq)]
enum Span { #[default] Week, Month, Season }

/// A game or programme that has just started and was asked about.
struct Banner { title: String, note: String, offer: Offer, until: f64 }

#[derive(Default)]
pub(crate) struct Guide {
    view: View,
    /// The tab a page inside Live TV goes back to.
    under: View,
    sport: SportFeed,
    pub(crate) sport_at: f64,
    sport_pending: bool,
    tv: TvFeed,
    pub(crate) tv_at: f64,
    tv_pending: bool,
    /// The Sport tab: one sport or all, the day shown (none: today), the week grid or a day's list, the game chosen.
    only: Option<String>,
    day: Option<i64>,
    span: Span,
    /// The Week view: how many weeks after this one it is, or before it.
    week: i64,
    /// The Month view: how many months ahead it is or back, the day opened in it, and each month read (when, by its first day).
    month: i64,
    month_day: Option<i64>,
    months: HashMap<i64, (f64, Option<Vec<Event>>)>,
    /// The Season view: how many seasons back it is, which of a race series' tables shows, and each season read (when), by
    /// its sport and how far back it is.
    season_back: i64,
    season_table: usize,
    /// The round the pointer is over on the year's lines: its sport, how many seasons back, and which.
    over: Option<(String, i64, usize)>,
    /// The round whose page shows, over the season or whatever it was opened from; and what each has beyond its season.
    round: Option<season::Opened>,
    round_details: HashMap<(String, i64, usize), (f64, Option<RoundDetail>)>,
    /// The round the pointer is over on a championship's chart.
    run_at: Option<usize>,
    seasons: HashMap<(String, i64), (f64, Option<Season>)>,
    /// Those the Season view opens on were asked for before it was opened.
    seasons_ahead: bool,
    /// When a phone's day strip was last pressed: the page then moves by itself, and which day it passes isn't news.
    day_pressed: f64,
    /// How wide the page was last drawn, for whatever is pressed on it. Nothing until then.
    page_w: std::cell::Cell<f32>,
    chosen: Option<String>,
    /// The game page's Score, Streams and Table.
    game_tab: u8,
    /// Lists opened past their first few rows, by key.
    more: std::collections::HashSet<String>,
    teams: HashMap<String, Option<Vec<Club>>>,
    tables: HashMap<String, (f64, Option<Vec<Table>>)>,
    /// Games opened, in full: when each was asked for, and the answer.
    details: HashMap<String, (f64, Option<GameDetail>)>,
    /// The TV tab: which kind of programme, and the one chosen (its channel's key and start).
    kind: u8,
    programme: Option<(String, i64)>,
    /// All channels and the picker: a country's channels, the kind shown, and the one chosen with all its streams.
    browse: Browse,
    pub(crate) browse_at: f64,
    browse_pending: bool,
    region: Option<String>,
    channel_kind: Option<&'static str>,
    detail: Option<Detail>,
    /// The channel asked for last: an earlier one's answer comes too late.
    detail_for: String,
    draft: Option<Draft>,
    order: Option<Vec<Mark>>,
    sheet: Option<Sheet>,
    /// What's playing, with its other streams, for the player's list.
    offer: Option<Offer>,
    /// What has been watched, latest last, to go back to from the player.
    been: Vec<Offer>,
    /// The stream being played, after the name of its way, and those given up before it.
    trying: (String, String),
    given_up: Vec<GivenUp>,
    /// There is none left, and the player says so.
    gave_out: bool,
    /// Till when it waits to hear of its channel's others before it says that. 0: it isn't waiting.
    more_by: f64,
    /// The streams of the channel that `heard_for` is one of, once core has listed them; none when it is of no channel.
    streams: Vec<Stream>,
    heard_for: String,
    /// What On now offers, once asked for, and when to ask again.
    now_feed: Option<Now>,
    now_pending: bool,
    pub(crate) now_at: f64,
    /// Games whose score was asked for while scores are hidden.
    revealed: std::collections::HashSet<String>,
    /// The channel that's playing with its programmes, the stream it was asked for by, and when to ask again.
    watching: Option<Card>,
    watching_for: String,
    watching_at: f64,
    /// Where the remote was as each page and list over the tab opened, to put it back.
    came: Vec<(String, f32)>,
    /// How far down the page is.
    page_y: f32,
    /// What was pressed to start what's playing, to go back to after it.
    pub(crate) played_from: Option<String>,
    banner: Option<Banner>,
    preview: Option<preview::Preview>,
    pub(crate) reminded: std::collections::HashSet<String>,
    /// Other copies of what's playing, tried when one won't open.
    spare: Vec<(String, String)>,
    /// The live channel a recording of it was gone to from, to go back to.
    pub(crate) return_to: Option<Offer>,
    /// The pointer is over the header's tabs, which are bright then however far down the page is.
    pub(crate) tabs_over: bool,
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
    pub(crate) refresh: f64,
    error: Option<&'static str>,
    /// Every live category there is, for the parental controls to list.
    pub(crate) categories: Vec<String>,
    /// Categories hidden by the parental controls (empty when unlocked).
    hidden: Vec<String>,
    loaded: bool,
    /// A game's page was opened from a search: what was searched for, and on which page.
    pub(super) searched_from: Option<(String, Dest)>,
    /// The catalogue tag the feeds' composed titles were made in; a change refetches them.
    lang_tag: Option<&'static str>,
}

/// A stream that wouldn't play: the name of its way, its key, and whether it was found to have nothing on it.
#[derive(Clone)]
struct GivenUp { way: String, key: String, dead: bool }

/// How many of the pressed way's own streams are tried before the other ways'.
const FIRST: usize = 6;

fn now() -> i64 {
    crate::net::wall_ms()
}

/// The minute it is, for what only shows times to the minute.
pub(crate) fn minute() -> i64 { now() / MIN }

#[cfg(any(windows, test))]
pub(crate) use feed::{clock, zone};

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
    #[cfg(any(target_os = "macos", feature = "mpv"))]
    {
        crate::mac::local_minutes(t.div_euclid(1000) - now() / 1000)
    }
    #[cfg(not(any(windows, target_os = "android", target_os = "macos", target_arch = "wasm32", feature = "mpv")))]
    {
        (t / MIN).rem_euclid(1440)
    }
}

fn day(n: i64) -> String {
    match n {
        0 => t!("Today").to_owned(),
        1 => t!("Tomorrow").to_owned(),
        n => tf!("live.inDays", "n" => n),
    }
}

fn px(t: i64) -> f32 {
    (t as f64 / MIN as f64) as f32 * SCALE
}
fn millis(x: f32) -> i64 {
    (x / SCALE * MIN as f32) as i64
}

/// Core's word for a stream's kind (`live_pages::groups`).
#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Genre {
    News, Sports, Entertainment, Movies, Kids, Documentary, Music, Lifestyle,
    Local, Religious, #[serde(rename = "loop")] Loops, #[default] #[serde(other)] Other,
}

impl Genre {
    const ALL: [Self; 12] = [Self::News, Self::Sports, Self::Entertainment, Self::Movies,
        Self::Kids, Self::Documentary, Self::Music, Self::Lifestyle, Self::Local,
        Self::Religious, Self::Loops, Self::Other];
    fn label(self) -> &'static str {
        match self {
            Self::News => t!("News"), Self::Sports => t!("Sports"), Self::Entertainment => t!("Entertainment"),
            Self::Movies => t!("Movies"), Self::Kids => t!("Kids"), Self::Documentary => t!("Documentary"),
            Self::Music => t!("Music"), Self::Lifestyle => t!("Lifestyle"), Self::Local => t!("Local stations"),
            Self::Religious => t!("Religious"), Self::Loops => t!("24/7 shows"), Self::Other => t!("More channels"),
        }
    }
}

fn region_name(code: &str) -> String {
    match code {
        "AU" => t!("Australia"), "US" => t!("United States"), "GB" => t!("United Kingdom"),
        "IN" => t!("India"), "CA" => t!("Canada"), "NZ" => t!("New Zealand"),
        "IE" => t!("Ireland"), "PK" => t!("Pakistan"), "BD" => t!("Bangladesh"),
        "FR" => t!("France"), "DE" => t!("Germany"), "ES" => t!("Spain"), "IT" => t!("Italy"),
        "SE" => t!("Sweden"), "DK" => t!("Denmark"), "NO" => t!("Norway"), "FI" => t!("Finland"), "NL" => t!("Netherlands"), "BE" => t!("Belgium"),
        "PT" => t!("Portugal"), "PL" => t!("Poland"), "GR" => t!("Greece"), "TR" => t!("Turkey"), "RO" => t!("Romania"), "CH" => t!("Switzerland"), "AT" => t!("Austria"),
        "BR" => t!("Brazil"), "MX" => t!("Mexico"), "AR" => t!("Arabic"), "ZA" => t!("South Africa"), "LK" => t!("Sri Lanka"), "NP" => t!("Nepal"),
        _ => code,
    }.to_owned()
}

/// Desktop's header fades as the page under it scrolls.
fn report_desktop_header_scroll(s: &mut State, y: f32) { if desktop_layout() { s.set_tv_scroll(y); } }

fn is_header(name: &str) -> bool {
    let n = name.trim();
    n.contains("###") || n.starts_with("===") || n.starts_with("***") || n.starts_with("---") || n.starts_with("★★★")
}
fn my_tv(c: &Channel) -> bool { c.saved_order.is_some() || c.favourite }

impl Guide {
    fn set_groups(&mut self) {
        self.groups = vec![Group::All, Group::MyTv, Group::Favourites, Group::Sports];
        self.groups.extend(Genre::ALL.into_iter().filter(|g| *g != Genre::Sports).map(Group::Genre));
        let regions: std::collections::BTreeSet<_> = self.data.groups.iter().filter(|g| !g.0.is_empty()).map(|g| g.0.clone()).collect();
        self.groups.extend(regions.into_iter().map(Group::Region));
        self.groups.extend(self.data.categories.iter().filter(|n| !self.hidden.contains(n)).cloned().map(Group::Category));
        if matches!(&self.group, Group::Category(n) if self.hidden.contains(n)) {
            self.group = Group::All;
        }
    }

    fn shown(&self, ci: usize) -> bool {
        let channel = &self.data.channels[ci];
        !channel.header && !self.hidden.contains(&channel.category)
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

    /// The guide's grid is up, not another page.
    pub(crate) fn guide_shown(&self) -> bool { self.view == View::Guide }

    /// Which of the three tabs is showing, unless a page inside one is.
    pub(crate) fn tab_shown(&self) -> Option<usize> { [View::Sport, View::Tv, View::Guide].iter().position(|v| *v == self.view) }

    /// The key of the part of this page that scrolls up and down.
    pub(crate) fn scroller(&self) -> &'static str {
        if self.guide_shown() { GRID } else { "page" }
    }

    /// A list of streams is open.
    pub(crate) fn listing(&self) -> bool { self.sheet.is_some() }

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
        self.round = None;
        while self.back() {}
    }

    /// Remembers what the remote is on, before something opens over it.
    fn leave(&mut self, tx: &Tx) { self.came.push((tx.focused_path().and_then(|p| p.rsplit('/').next()).unwrap_or("").to_string(), self.page_y)); }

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
                    Group::Sports => self.data.genre(c) == Genre::Sports,
                    Group::Genre(genre) => self.data.genre(c) == *genre,
                    Group::Region(region) => self.data.region(c) == region,
                    Group::Category(name) => c.category == *name,
                };
                keep.then_some(i)
            })
            .collect();
        if self.group == Group::MyTv {
            self.rows.sort_by_key(|&i| self.data.channels[i].saved_order.unwrap_or(i64::MAX));
        } else if matches!(self.group, Group::Genre(_) | Group::Sports) {
            let data = &self.data;
            self.rows.sort_by_cached_key(|&i| (!data.preferred_regions.iter().any(|r| r == data.region(&data.channels[i])), !my_tv(&data.channels[i])));
        }
    }

    pub(crate) fn close_picker(&mut self) -> bool {
        self.picker.take().is_some()
    }

    fn station(&self, row: usize) -> Option<&Channel> {
        self.data.channels.get(*self.rows.get(row)?)
    }
}

fn apply_window(g: &mut Guide, clock: f64, Whole(data): Whole, tx: &mut Tx) {
    g.loaded = true;
    if data.cached {
        // The saved first view paints immediately; fetch the live window right after.
        g.refresh = clock + 0.5;
        tx.wake_after(Duration::from_millis(500));
    } else if data.sorting {
        g.refresh = clock + 2.0;
    } else if !data.channels.is_empty() && !data.guide_loading {
        // The grid runs hours past the screen, so only renamed event slots are missed by a later read.
        g.refresh = clock + 300.0;
    }
    g.error = None;
    let old = std::mem::replace(&mut g.data, data);
    // Letting go of tens of thousands of channels takes longer than a frame.
    #[cfg(not(target_arch = "wasm32"))]
    if old.channels.len() > 1000 { std::thread::spawn(move || drop(old)); }
    #[cfg(target_arch = "wasm32")]
    drop(old);
    g.set_groups();
    g.filter();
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
            (self.live.sport_at, self.live.tv_at) = (0.0, 0.0);
            self.live.set_groups();
            self.live.filter();
        }
        let tag = crate::i18n::tag();
        if self.live.lang_tag.is_some_and(|old| old != tag) {
            // Titles and notes core and the feed compose are already in words; read them again in the new language.
            self.live.error = None;
            self.live.banner = None;
            (self.live.sport_at, self.live.tv_at, self.live.browse_at, self.live.refresh, self.live.now_at) = (0.0, 0.0, 0.0, 0.0, 0.0);
        }
        self.live.lang_tag = Some(tag);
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
        // Only the grid reads every stream; it is megabytes with a big playlist.
        let wanted = g.view == View::Guide;
        if wanted && !g.pending && !g.saving && (self.clock >= g.refresh || (outside && g.error.is_none())) {
            g.pending = true;
            let from = left - 60 * MIN;
            let whose = self.account_epoch;
            // The first answer is what core saved of it last time.
            net::get(
                &self.handle,
                &format!("/api/live?from={from}"),
                move |s, result: Result<Whole, String>, tx| {
                    // Asked for by an account that has been left since.
                    if s.account_epoch != whose { return; }
                    let g = &mut s.live;
                    g.pending = false;
                    g.refresh = s.clock + 10.0;
                    match result {
                        Ok(data) => apply_window(g, s.clock, data, tx),
                        Err(_) => {
                            // Keep the last good window visible; retry quietly instead of flashing an error.
                            if !g.loaded {
                                g.error = Some(t!("Couldn’t refresh the guide. Retrying…"));
                                tx.announce(t!("Couldn’t refresh the guide. Retrying…"), rune::LiveRegion::Polite);
                            }
                            tx.instant();
                        }
                    }
                },
            );
        }
        self.poll_feeds(tx);
        tx.wake_after_key(rune::WakeKey::new(0x4c495645), Duration::from_secs(if self.live.settling() { 2 } else { 10 }));
        changed
    }

    fn favourite(&mut self, i: usize) {
        if self.live.saving || self.live.pending {
            return;
        }
        let Some(c) = self.live.station(i) else { return };
        let body = serde_json::json!({"key":c.key,"favourite":!c.favourite});
        haptics::switched(!c.favourite);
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
                s.live.tv_at = 0.0;
                s.live.error = None;
            } else {
                s.live.error = Some(t!("Couldn’t save favourite. Check your connection."));
                tx.announce(t!("Couldn’t save favourite. Check your connection."), rune::LiveRegion::Assertive);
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
        let (key, name, category) = (c.key.clone(), c.name.clone(), c.category.clone());
        self.live.anew();
        self.live.offer = Some(Offer::stream(&key, &name));
        self.open_stream(&name, Some(category), &key);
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
    let (x, y) = match (group, p.fit) { (false, _) => (0.0, 90.0), (_, Fit::Phone) => (0.0, 46.0), _ => (208.0, 46.0) };
    let count = if group { g.groups.len() } else { 4 };
    let list = col()
        .key("guide-choices")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            tall(38.0),
            move |_: &State, i| Cow::Owned(format!("choice-{group}-{i}")),
            move |s: &State, i| {
                let name = if group {
                    s.live.groups.get(i).map(Group::title).unwrap_or_default()
                } else {
                    day(i as i64)
                };
                // The group shown, or the day the guide is scrolled to.
                let on = if group { s.live.groups.get(i) == Some(&s.live.group) } else { i as i64 == s.live.day_shown() };
                let choice = row().role("button").label(name.clone()).checked(on).w_full()
                    .h(tall(38.0))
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
                    .on_choose(move |s: &mut State, tx: &mut Tx| {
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
        .child(el().w_full().h_full().on_background_press(|s: &mut State| {
            s.live.close_picker();
        }))
        .child({
            let panel = col()
                .key(if group { "live-groups" } else { "live-days" })
                .absolute(x, y)
                .w((if group { 300.0f32 } else { 180.0 }).min(p.width))
                .h((count as f32 * tall(38.0) + 16.0).min(h - y - 12.0))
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
            let when = if *start <= g.now { t!("Now").to_owned() } else { clock(*start) };
            details.push_str(&tf!("live.stationDetail", "when" => when, "title" => title, "until" => clock(*stop)));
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
        .role("button").label(details.clone())
        .help(details)
        // Inside its edge: it and the star touch.
        .stop().focus_ring(2.0, -2.0, Color::WHITE).on_press(move |s: &mut State| s.tune(i));
    station = holds(station, &format!("station-{}", ch.key), Offer::stream(&ch.key, &ch.name));
    if let Some((img, url)) = ch.logo.as_ref().and_then(|url| { let url = fitted(url.clone(), 48.0); Some((s.images.get(&s.handle, &url)?, url)) }) {
        let logo = if small { 28.0 } else { 38.0 };
        station = station.child(parts::logo(el().size(logo, logo), &url, &img));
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
        .role("button")
        .label(t!("Toggle favourite"))
        .help(t!("Toggle favourite"))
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
                tf!("live.left", "time" => length(stop - g.now))
            } else {
                between(*start, *stop)
            };
            let mut block = col()
                .key(guide_key(&ch.key, *start, current))
                .absolute(x, 0.0)
                .size((w - 5.0).max(1.0), ROW - 6.0)
                .radius(10.0)
                .fill(c(if current { 0x2C2C2C } else { 0x181818 }))
                .role("button").label(tf!("live.programmeInfo", "title" => title, "info" => info))
                .help(tf!("live.programmeInfo", "title" => title, "info" => info));
            let ahead = *start > g.now;
            let set = ahead && !s.asked.reminders.is_empty() && s.reminded(&reminder_id(&ch.key, *start));
            // A recording is only for airings still ahead or on now; the compact icon leaves the title its room.
            let record = (*stop > g.now && crate::recordings::enabled()).then(|| {
                let (source, stream) = crate::recordings::stream_parts(&ch.key);
                let what = crate::recordings::RuleWhat::Programme { title: title.to_string(), source: source.to_string(), stream: stream.to_string(), channel: ch.name.clone(), at: *start, end: *stop };
                crate::ui::recordings::record_icon(s, &format!("rec-guide-{}-{start}", ch.key), what)
            });
            if w > 170.0 {
                block = block.px(10.0).justify_center().child(row().w_full().gap(8.0).items_center()
                    .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0)
                        .child(label(title, 14.0, 600.0, c(INK)).truncate())
                        .child(row().gap(6.0).items_center().children(set.then(|| icon(&icons::BELL, 12.0).color(c(INK)))).child(label(info, 12.0, 400.0, c(DIM)).truncate().shrink())))
                    .children(record));
            } else if w > 60.0 {
                block = block
                    .px(10.0)
                    .justify_center()
                    .gap(4.0)
                    .child(label(title, 14.0, 600.0, c(INK)).truncate())
                    .child(row().gap(6.0).items_center().children(set.then(|| icon(&icons::BELL, 12.0).color(c(INK)))).child(label(info, 12.0, 400.0, c(DIM)).truncate().shrink()).children(record));
            }
            if ahead {
                let start = *start;
                block = block
                    .cursor(Cursor::Pointer)
                    .hover_fill(c(0x222222))
                    .press_fill(c(0x2C2C2C))
                    .stop()
                    .focus_ring(2.0, -2.0, Color::WHITE)
                    .on_press(move |s: &mut State, tx: &mut Tx| { s.remind_programme(i, start); tx.instant(); });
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
                block = holds(block, &format!("now-{}", ch.key), Offer::stream(&ch.key, &ch.name));
            }
            line = line.child(block);
        }
    }
    if !filled {
        let status = if g.data.guide_loading || left < g.data.from || end > g.data.until {
            t!("Loading guide…")
        } else {
            t!("No guide for this channel")
        };
        line = line.child(holds(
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
                .help(t!("Watch live"))
                .stop().focus_ring(2.0, -2.0, Color::WHITE).on_press(move |s: &mut State| s.tune(i))
                .child(label(status, 13.0, 400.0, c(DIM)).truncate().shrink()),
            &format!("now-{}", ch.key), Offer::stream(&ch.key, &ch.name),
        ));
    }
    row().h(ROW).pl(g.x.max(0.0)).gap(6.0).child(tile).child(line)
}

/// A programme's key in the guide: "now-" and its channel for what's on.
fn guide_key(channel: &str, start: i64, current: bool) -> String { if current { format!("now-{channel}") } else { format!("later-{channel}-{start}") } }
fn reminder_id(channel: &str, start: i64) -> String { format!("{channel}|{start}") }

/// The programme before or after the guide's `focused` one: its key and times. None at either end, where a remote's step
/// is the page's own.
fn guide_beside(list: &[Prog], channel: &str, focused: &str, now: i64, right: bool) -> Option<(String, i64, i64)> {
    let on = |x: &Prog| x.0 <= now && x.1 > now;
    let at = if focused == guide_key(channel, 0, true) { list.iter().position(on)? }
        else { let start: i64 = focused.rsplit_once('-')?.1.parse().ok()?; list.iter().position(|x| x.0 == start)? };
    let to = if right { list.get(at + 1)? } else { list.get(at.checked_sub(1)?)? };
    // What's over can't be watched from here.
    (to.1 > now).then(|| (guide_key(channel, to.0, on(to)), to.0, to.1))
}

/// Left and Right on a TV go along a channel's programmes, bringing the time they're at into view. `span`: how much of it
/// the guide shows.
fn guide_step(s: &mut State, span: i64, right: bool, tx: &mut Tx) -> bool {
    let Some(focused) = tx.focused().map(str::to_string) else { return false };
    let Some(rest) = focused.strip_prefix("now-").or_else(|| focused.strip_prefix("later-").and_then(|r| r.rsplit_once('-')).map(|r| r.0)) else { return false };
    let g = &s.live;
    let Some(ci) = g.data.channels.iter().position(|c| c.key == rest) else { return false };
    // Past the last there's only the buttons over the guide; before what's on is the channel itself.
    let Some((key, start, stop)) = guide_beside(g.schedule(ci), rest, &focused, g.now, right) else { return right };
    let left = g.left();
    if stop < left + 10 * MIN || start > left + span - 30 * MIN { tx.scroll_to_x(GRID, px(start - 30 * MIN - g.origin).max(0.0)); }
    tx.focus_when_shown(key, true);
    true
}

fn guide_page(s: &State, w: f32, h: f32) -> El {
    let g = &s.live;
    let p = Page::of(w);
    let (width, side) = (p.width, tile(p));
    // On a narrow tablet the tabs take a line of their own, above the guide's own controls.
    let above = if p.phone() && !tabs_above() { 56.0 } else { 0.0 };
    // Clear of a phone's bottom bar too (`foot` is 0 elsewhere).
    let height = (h - page_header() - foot() - 26.0 - above).max(160.0);
    let span = millis(width - side);
    let left = g.left();
    let bar = tall(42.0);
    let mut controls = row()
        .w_full()
        .h(bar)
        .gap(if p.phone() { 8.0 } else { 14.0 })
        .items_center()
        .children(switch(s).filter(|_| !p.phone()))
        .child(
            pick_with("guide-group".into(), &g.group.title(), &icons::CHEVRON_DOWN)
                .max_w(218.0).shrink().min_w(0.0)
                .stop()
                .on_press(|s: &mut State, tx: &mut Tx| { s.live.picker = Some(Picker::Group); tx.instant(); }),
        )
        .children((!p.phone() && !g.rows.is_empty()).then(|| label(plural(g.rows.len(), Count::Channel), 14.0, 400.0, c(DIM)).shrink().truncate()))
        .child(el().grow(1.0));
    for (arrow, delta) in [(Some((&icons::CHEVRON_LEFT, t!("Earlier"))), -span), (None, 0), (Some((&icons::CHEVRON_RIGHT, t!("Later"))), span)] {
        let key = format!("guide-{delta}");
        let button = match arrow {
            Some((arrow, help)) => pick_with(key, "", arrow).role("button").label(help).help(help),
            None => pick(key, t!("Now"), false).label(t!("Now")),
        };
        controls = controls.child(button.stop().on_choose(move |s: &mut State, tx: &mut Tx| {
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
                pick_with("guide-day".into(), &day(g.day_shown()), &icons::CHEVRON_DOWN)
                    .stop()
                    .on_press(|s: &mut State, tx: &mut Tx| { s.live.picker = Some(Picker::Day); tx.instant(); }),
            ),
        )
        .child(ruler);
    let mut root = col()
        .absolute(p.inset, page_header() + 8.0 + above)
        .size(width, height)
        // Under the rows, so it shows between them and never runs through a title.
        .children(now_on.then(|| el().pin(Some(side + at - 0.75), Some(bar + 42.0), None, Some(0.0)).w(1.5).fill(c(0xD0393F))))
        .child(controls)
        .child(header);
    let trouble = g.error.filter(|_| !g.rows.is_empty());
    if let Some(e) = trouble { root = root.child(label(e, 13.0, 500.0, white(0.8)).h(24.0)); }
    if g.rows.is_empty() {
        root = root.child(blank(p, if g.error.is_some() {
            t!("Couldn’t load channels. Retrying…")
        } else if !g.loaded {
            t!("Loading channels…")
        } else if matches!(g.group, Group::Favourites | Group::MyTv) {
            t!("Star a channel to add it here.")
        } else if g.group == Group::Sports {
            t!("No sports channels in the guide right now.")
        } else {
            t!("No channels yet. Check your playlists in Settings.")
        }));
    } else {
        let rows = col()
            .key("guide-rows")
            .w(width + px(3 * DAY))
            .growth(GrowthSpec::default())
            .virtual_rows_key_with(
                g.rows.len(),
                ROW,
                |s: &State, i, emit: &mut dyn FnMut(&str)| emit(s.live.station(i).map_or("", |c| &c.key)),
                move |s: &State, i| station_row(s, i, width, side),
            )
            .virtual_rows_version(g.version);
        // On a TV, Up and Down go along the channels, and Left and Right along a channel's programmes.
        let grid = |e: El| if !p.tv() { e } else {
            e.directional_focus().on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| match ev.key {
                rune::Key::Right => guide_step(s, span, true, tx),
                rune::Key::Left => guide_step(s, span, false, tx),
                _ => false,
            })
        };
        root = root.child(grid(
            col()
                .key(GRID)
                .w_full()
                .h(height - bar - 46.0 - if trouble.is_some() { 24.0 } else { 0.0 })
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
    if let Some(tabs) = switch(s).filter(|_| p.phone()) { return el().w_full().h_full().child(tabs.absolute(p.inset - 13.0, page_header() + 8.0)).child(root); }
    root
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    s.live.page_w.set(w);
    view_page(s, w, h)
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
        View::Tv => whatson::page(s, w),
        View::Channels => browse::channels_page(s, w),
        View::Picker => browse::picker_page(s, w),
        View::Guide => guide_page(s, w, h),
    }
}

/// The time now, on the guide's ruler and My TV's.
pub(super) fn now_pill(t: i64) -> El { el().w(50.0).h(21.0).radius(11.0).center().fill(c(0xD0393F)).child(label(clock_parts(t).0, 12.0, 700.0, Color::WHITE)) }

/// A channel's logo; a plain screen in its place where it has none.
fn logo(s: &State, ch: &Channel, size: f32) -> El {
    match ch.logo.as_ref().and_then(|url| { let url = fitted(url.clone(), size); Some((s.images.get(&s.handle, &url)?, url)) }) {
        Some((img, url)) => parts::logo(el().size(size, size), &url, &img),
        None => el().size(size, size).center().child(icon(&icons::LIVE, size * 0.5).color(white(0.35))),
    }
}

fn watch(s: &mut State, ci: usize) { s.tune_channel(ci); }

impl Guide {
    /// Opens on a page by its name, for looking at one without clicking to it (`JASKTV_START`).
    pub(crate) fn start_on(&mut self, page: &str) {
        (self.only, self.span, self.season_back, self.round) = (None, Span::Week, 0, None);
        // "game:<id>": the week with that game open.
        self.chosen = page.strip_prefix("game:").map(str::to_string);
        // "week:<weeks ahead>", -1 for the last.
        self.week = page.strip_prefix("week:").and_then(|n| n.parse().ok()).unwrap_or(0);
        // "season:<sport>:<seasons back>", either left out.
        if let Some(rest) = page.strip_prefix("season") {
            self.span = Span::Season;
            for x in rest.split(':').filter(|x| !x.is_empty()) { match x.parse() { Ok(n) => self.season_back = n, Err(_) => self.only = Some(x.to_string()) } }
        }
        // "round:<sport>:<seasons back>:<which>".
        if let Some(rest) = page.strip_prefix("round:") {
            let x: Vec<&str> = rest.split(':').collect();
            if let [sport, back, n] = x[..] { self.round = Some(season::Opened { at: (sport.into(), back.parse().unwrap_or(0), n.parse().unwrap_or(0)), ..Default::default() }); (self.span, self.only) = (Span::Season, Some(sport.into())); }
        }
        // "month:<months ahead>:<day of it>": the Month view, with that day open.
        if let Some(rest) = page.strip_prefix("month") {
            let mut n = rest.split(':').skip(1).filter_map(|x| x.parse::<i64>().ok());
            (self.span, self.month) = (Span::Month, n.next().unwrap_or(0));
            self.month_day = n.next().map(|d| month_first(day_of(now()), self.month) + d - 1);
        }
        self.view = match page { "tv" => View::Tv, "guide" => View::Guide, "channels" => View::Channels, "choose" => View::Choose, "picker" => View::Picker, _ => View::Sport };
        self.under = if matches!(self.view, View::Channels | View::Picker) { View::Tv } else { View::Sport };
    }

    #[cfg(test)]
    pub(crate) fn on_page(&self, v: &View) -> bool { self.view == *v }

    /// Has the sports read again at once: a team is followed now that wasn't.
    pub(crate) fn reread_sport(&mut self) { self.sport_at = 0.0; }
    /// Every page asks for what it shows as soon as it's looked at.
    pub(crate) fn ask_again(&mut self) { (self.sport_at, self.tv_at, self.browse_at, self.refresh) = (0.0, 0.0, 0.0, 0.0); }

    /// Core is still working something out: ask again soon.
    fn settling(&self) -> bool { self.sport.loading || self.tv.loading || self.browse.loading || self.data.sorting }
}

impl State {
    /// Opens a page of Live TV at its top.
    pub(crate) fn live_view(&mut self, v: View, tx: &mut Tx) {
        self.live.preview = None;
        self.stir(tx);
        tx.instant();
        let g = &mut self.live;
        g.sheet = None;
        g.close_picker();
        g.searched_from = None;
        if matches!(v, View::Sport | View::Tv | View::Guide) { g.came.clear(); g.round = None; g.view = v; } else { g.leave(tx); g.open(v); }
        land(tx, match &g.view {
            View::Sport => "live-tab-0".into(), View::Tv => "live-tab-1".into(), View::Guide => "live-tab-2".into(),
            View::Game(id) => g.event(id).map_or("live-back", sport::landing).into(),
            View::Choose => format!("pick-sport-{}", g.sport.sports.first().map(|i| i.key.as_str()).unwrap_or("")),
            View::Channels => "kind-all".into(), View::Picker => "pick-kind-Main channels".into(),
        });
        if matches!(g.view, View::Channels | View::Picker) { g.browse_at = 0.0; }
        if g.view != View::Guide && g.x != 0.0 { g.x = 0.0; tx.scroll_to_x(GRID, 0.0); }
        tx.scroll_to_y("page", 0.0);
        report_desktop_header_scroll(self, 0.0);
        self.poll_live(tx);
    }

    /// One step back inside Live TV, with a remote back where it was; false on a tab.
    pub(crate) fn live_back(&mut self, tx: &mut Tx) -> bool {
        // Over a search's results, which aren't a page of Live TV's, only the list goes.
        if searching(self) && self.live.sheet.take().is_some() {
            if let Some((key, _)) = self.live.came.pop() { land(tx, key); }
            tx.instant();
            return true;
        }
        if self.live.view == View::Sport && self.close_round(tx) { return true; }
        // Back to the results it was found among.
        if let Some((words, dest)) = self.live.searched_from.take().filter(|_| matches!(self.live.view, View::Game(_))) {
            self.select(dest, tx);
            self.query = rune::TextEdit::new(&words);
            return true;
        }
        if !self.live.back() { return false; }
        if let Some((key, y)) = self.live.came.pop() {
            land(tx, key);
            // A remote's page follows what it lands on.
            if !on_tv() { tx.scroll_to_instant("page", 0.0, y); }
        }
        tx.instant();
        true
    }

    /// The sport and TV pages' own data, while they show.
    fn poll_feeds(&mut self, tx: &mut Tx) {
        let clock = self.clock;
        let g = &mut self.live;
        // The page was closed since, and read less often: its scores are old.
        if g.view_is_sport() && g.sport_at > clock + 300.0 && g.sport_at < f64::MAX { g.sport_at = clock; }
        if matches!(g.tab(), View::Sport) && !g.sport_pending && clock >= g.sport_at { self.load_sport(); }
        if matches!(self.live.tab(), View::Sport) && self.live.span == Span::Month && self.live.sport.loaded { self.load_month(month_first(day_of(self.live.now), self.live.month)); }
        if matches!(self.live.tab(), View::Sport) && self.live.span == Span::Week && self.live.week != 0 && self.live.sport.loaded { for m in self.live.week_months() { self.load_month(m); } }
        if matches!(self.live.tab(), View::Sport) && self.live.span == Span::Season && self.live.sport.loaded { self.load_seasons(); }
        if matches!(self.live.tab(), View::Sport) && self.live.span == Span::Week && self.live.sport.loaded { self.load_next_rounds(); }
        if desktop_layout() && matches!(self.live.tab(), View::Sport) && self.live.sport.loaded { self.load_ahead(); }
        self.load_round();
        self.load_open_game();
        let g = &mut self.live;
        if matches!(g.tab(), View::Tv) && !g.tv_pending && clock >= g.tv_at { self.load_tv(); }
        let g = &mut self.live;
        if matches!(g.view, View::Channels | View::Picker) && !g.browse_pending && clock >= g.browse_at { self.load_browse(); }
        let _ = tx;
    }

    /// What the Month and Season views would open on, before they're opened: once, and never again until they are.
    fn load_ahead(&mut self) {
        let ahead: &[i64] = if self.live.span == Span::Month { &[-1, 1] } else { &[0] };
        for n in ahead {
            let first = month_first(day_of(self.live.now), self.live.month + n);
            if !self.live.months.contains_key(&first) { self.load_month(first); }
        }
        if !self.live.seasons_ahead && !self.live.sport.followed.is_empty() { self.live.seasons_ahead = true; self.load_seasons(); }
    }

    /// The playlist's live categories, for the parental controls.
    pub(crate) fn load_categories(&mut self) {
        net::get(&self.handle, "/api/live/categories", |s, r: Result<Vec<String>, String>, tx| {
            if let Ok(all) = r { s.live.categories = all; tx.instant(); }
        });
    }

    /// Hides or shows how every game is going, as the viewer has it, but for those asked for.
    pub(super) fn conceal_scores(&mut self) {
        let hide = self.prefs.hide_scores;
        let g = &mut self.live;
        for e in g.sport.events.iter_mut().chain(g.months.values_mut().filter_map(|m| m.1.as_mut()).flatten()) { e.conceal(hide && !g.revealed.contains(&e.id)); }
    }

    fn load_tv(&mut self) {
        self.live.tv_pending = true;
        net::get(&self.handle, "/api/live/tv", |s, r: Result<TvFeed, String>, tx| {
            let g = &mut s.live;
            g.tv_pending = false;
            match r {
                Ok(mut f) => {
                    // Pictures come once the catalogue has been read, a minute or so after a start.
                    g.tv_at = s.clock + if f.loading { 2.0 } else if f.guide_loading { 5.0 } else if f.art.is_empty() { 20.0 } else { 300.0 };
                    f.loaded = true;
                    g.tv = f;
                }
                Err(_) => { g.tv_at = s.clock + 15.0; g.tv.failed = !g.tv.loaded; }
            }
            tx.instant();
        });
    }

    fn load_sport(&mut self) {
        self.live.sport_pending = true;
        net::get(&self.handle, "/api/live/on", |s, r: Result<OnTv, String>, tx| {
            let g = &mut s.live;
            g.sport_pending = false;
            match r {
                Ok(on) => {
                    let f = on.feed(now());
                    // Read only for the reminders when the page isn't open: now and then.
                    g.sport_at = s.clock + if f.loading { 2.0 } else if !g.view_is_sport() { 1800.0 } else if f.events.iter().any(|e| e.live) { 60.0 } else { 300.0 };
                    g.sport = f;
                }
                Err(_) => g.sport_at = s.clock + 15.0,
            }
            s.conceal_scores();
            tx.instant();
        });
    }

    /// Plays the first of a channel's or game's streams that opens. `sub`: the channel it's on, or what the stream is.
    pub(super) fn watch_keys(&mut self, title: &str, sub: &str, keys: &[String]) {
        if !keys.is_empty() { haptics::say(Feel::Press); }
        self.start_keys(title, sub, keys);
    }

    fn start_keys(&mut self, title: &str, sub: &str, keys: &[String]) {
        let Some((first, rest)) = keys.split_first() else { return };
        self.live.anew();
        self.live.spare = rest.iter().take(FIRST - 1).map(|k| (sub.to_string(), k.clone())).collect();
        self.live.offer = Some(Offer { title: title.to_string(), ways: vec![(if sub.is_empty() { title } else { sub }.to_string(), keys.to_vec())], ..Default::default() });
        let opener = self.live.sheet.take().and_then(|_| self.live.came.pop()).map(|c| c.0);
        self.open_stream(title, Some(sub.to_string()).filter(|x| !x.is_empty() && x != title), first);
        // From a list over the page, which is gone now: what opened it.
        if opener.is_some() { self.live.played_from = opener; }
    }

    /// Plays one of the TV page's channels, or of On now's.
    pub(crate) fn watch_tv(&mut self, key: &str) {
        let g = &self.live;
        let Some(card) = g.card(key) else { return };
        let t = now();
        let title = card.on.iter().find(|x| x.0 <= t && x.1 > t).map_or_else(|| card.name.clone(), |x| x.2.clone());
        let (name, keys) = (card.name.clone(), card.keys.clone());
        self.watch_keys(&title, &name, &keys);
        self.keep_offer(Offer::channel(key, &name, &keys));
    }

    /// Plays a stream known only by its key, as another device had it on: the game it is named for, else its channel.
    pub(crate) fn watch_key(&mut self, title: &str, key: &str) {
        let game = self.live.sport.events.iter().find(|e| e.title == title && e.ways.iter().any(|w| w.keys.iter().any(|k| k == key)));
        let offer = game.map_or_else(|| Offer::stream(key, title), sport::offer);
        // Another device may have asked for it, with no finger here.
        self.start_keys(title, "", &[key.to_string()]);
        self.live.offer = Some(offer);
    }

    fn open_stream(&mut self, title: &str, subtitle: Option<String>, key: &str) {
        self.live.trying = (subtitle.clone().unwrap_or_default(), key.to_string());
        (self.live.gave_out, self.live.more_by) = (false, 0.0);
        self.play(Playing { title: title.to_string(), subtitle, media_key: format!("live|{key}"), ..Default::default() }, vec![]);
    }

    /// The next stream of what's playing, after one wouldn't. False when there are no more, which the player then says.
    pub(crate) fn next_copy(&mut self, tx: &mut Tx) -> bool {
        let Some(key) = self.live_key().map(str::to_string) else { return false };
        if self.live.gave_out { return false; }
        let Some(p) = &mut self.play else { return false };
        let (title, dead, gave_up, listing) = (p.item.title.clone(), !p.nothing.is_empty(), p.gave_up(), p.streams_open);
        let ended = p.error.as_deref() == Some(crate::BROADCAST_ENDED);
        // Remembered, so the list of streams can say so.
        // A clip straight after another stream may be the provider still counting that one: no word on this one.
        let noted = p.stream_noted || p.nothing == "clip" && !self.live.given_up.is_empty();
        p.stream_noted |= gave_up;
        if gave_up && !noted { net::post("/api/live/seen", serde_json::json!({ "key": key, "ok": false, "why": if p.nothing.is_empty() && p.unplayable { "unplayable" } else { p.nothing } }).to_string()); }
        self.gather(&key);
        let way = Some(&self.live.trying).filter(|t| t.1 == key).map(|t| t.0.clone()).unwrap_or_default();
        // Its other streams have something else on once a game is over.
        let over = ended && self.playing_game().is_some_and(|e| e.done);
        if self.live.spare.is_empty() || over {
            if gave_up && !self.live.gave_out { self.give_out(GivenUp { way, key, dead }, tx); }
            return false;
        }
        let (from, next) = self.live.spare.remove(0);
        self.live.given_up.push(GivenUp { way, key: key.clone(), dead });
        let sub = Some(from).filter(|x| !x.is_empty() && *x != title);
        self.switching(|s| s.open_stream(&title, sub, &next));
        // A list that is open over the player stays: someone is choosing from it.
        if let (true, Some(sheet), Some(p)) = (listing, &mut self.live.sheet, &mut self.play) {
            p.streams_open = true;
            self.play_focus_pending = false;
            sheet.moved(&key, &next);
        }
        true
    }

    /// Nothing is left to try: says so, and puts a remote on what helps.
    fn give_out(&mut self, last: GivenUp, tx: &mut Tx) {
        if self.live.heard_for != last.key {
            // Its channel's other streams are on their way (`poll_watching`): a moment for them.
            if self.live.more_by == 0.0 { self.live.more_by = self.clock + 3.0; }
            if self.clock < self.live.more_by { tx.wake_after(Duration::from_millis(100)); return; }
        }
        self.live.given_up.push(last);
        self.live.gave_out = true;
        let words = player::last_words(self);
        let Some(p) = &mut self.play else { return };
        p.error = Some(words);
        if !p.streams_open && (on_tv() || tx.focus_visible()) { tx.focus_when_shown(player::way_out(self), true); }
        tx.instant();
    }

    /// What else is known of what's playing joins what is left to try: a game's streams as they are now, more of them named
    /// since it was pressed, and its channel's.
    fn gather(&mut self, key: &str) {
        let tried = [key.to_string()];
        let game = self.playing_game().map(|e| sport::others(e, &tried)).unwrap_or_default();
        self.live.or_else(game);
        if self.live.heard_for == key {
            let name = self.live.watching.as_ref().map(|c| c.name.clone()).unwrap_or_default();
            let channel = streams::same_channel(&self.live.streams, key).into_iter().map(|k| (name.clone(), k)).collect();
            self.live.or_else(channel);
        }
    }

    /// Asked to try again: from the first of them, once all have been tried.
    pub(crate) fn play_again(&mut self) {
        let title = self.play.as_ref().map(|p| p.item.title.clone()).unwrap_or_default();
        if self.live_key().is_none() || !self.live.gave_out || self.live.given_up.is_empty() { return self.retry_playback(); }
        let first = self.live.given_up.remove(0);
        self.live.spare = std::mem::take(&mut self.live.given_up).into_iter().map(|x| (x.way, x.key)).collect();
        self.switching(|s| s.open_stream(&title, Some(first.way).filter(|x| !x.is_empty()), &first.key));
    }

    /// Plays a programme that has been on, from its channel's catch-up.
    pub(crate) fn watch_past(&mut self, title: &str, channel: &str, key: &str, start: i64, end: i64) {
        self.live.return_to = None;
        haptics::say(Feel::Press);
        self.play_past(title, channel, key, start, end, 0);
    }

    /// From `into` it (ms).
    fn play_past(&mut self, title: &str, channel: &str, key: &str, start: i64, end: i64, into: i64) {
        // Broadcasts run late, so a few minutes over.
        let minutes = (end.min(now()) - start) / MIN + 5;
        self.live.anew();
        self.live.offer = None;
        self.play(Playing { title: title.to_string(), subtitle: Some(channel.to_string()), media_key: format!("past|{key}|{start}|{minutes}"), start: Some(into).filter(|ms| *ms > 0), ..Default::default() }, vec![]);
    }

    // ---- reminders ---------------------------------------------------------------------------------------------------

    /// Sets or takes back the reminder of a programme to come in the guide's row `i`.
    fn remind_programme(&mut self, i: usize, start: i64) {
        let g = &self.live;
        let Some(&ci) = g.rows.get(i) else { return };
        let ch = &g.data.channels[ci];
        let Some(x) = g.schedule(ci).iter().find(|x| x.0 == start) else { return };
        let r = crate::prefs::Reminder { id: reminder_id(&ch.key, start), title: format!("{} on {}", x.2, ch.name), at: start, keys: vec![ch.key.clone()] };
        self.toggle_reminder(r);
    }

    /// Shows a banner when something asked about starts, wherever in the app the user is. With the app closed a phone tells of it
    /// itself (notices.rs), and Windows does while another window is in front (telling.rs).
    pub(crate) fn poll_reminders(&mut self, tx: &mut Tx) -> bool {
        // Only by the clock: there's no window to show a banner in, and Windows tells instead (telling.rs).
        #[cfg(windows)]
        if crate::tray::asleep() { return false; }
        if self.live.banner.as_ref().is_some_and(|b| self.clock > b.until) { self.live.banner = None; tx.animated(); return true; }
        // Another device on this profile may have set one, or taken it back.
        if self.clock >= self.asked.at { self.load_reminders(); }
        if self.asked.reminders.is_empty() && self.asked.teams.is_empty() {
            tx.wake_after_key(rune::WakeKey::new(0x52454d49), Duration::from_secs(310));
            return false;
        }
        // Teams' games are only known from the schedule, so it's read now and then when nothing else asks for it.
        if !self.asked.teams.is_empty() && !self.live.sport_pending && self.clock >= self.live.sport_at {
            self.load_sport();
        }
        let t = now();
        let due = |at: i64| (0..15 * MIN).contains(&(t - at));
        let games = self.live.sport.events.iter().filter(|e| due(e.start) && !e.done && e.sides.iter().any(|x| self.asked.teams.contains(&x.id)))
            .map(|e| crate::prefs::Reminder { id: e.id.clone(), title: e.title.clone(), at: e.start, keys: e.best().map(|w| w.keys.clone()).unwrap_or_default() });
        let next = self.asked.reminders.iter().filter(|r| due(r.at)).cloned().chain(games).find(|r| !self.live.reminded.contains(&r.id));
        tx.wake_after_key(rune::WakeKey::new(0x52454d49), Duration::from_secs(20));
        let Some(r) = next else { return self.close_finish(tx) };
        self.live.reminded.insert(r.id.clone());
        // Windows has told it, or will.
        #[cfg(any(windows, test))]
        if !self.telling.window_tells(&r.id, r.at, t) { return false; }
        // Its streams as they are now: they're often named only on the day.
        let offer = self.live.event(&r.id).and_then(sport::best_offer).unwrap_or_else(|| Offer { title: r.title.clone(), ways: if r.keys.is_empty() { vec![] } else { vec![(r.title.clone(), r.keys.clone())] }, channel: r.keys.first().map(|k| format!("stream={}", crate::enc(k))), ..Default::default() });
        let note = t!("Starting now").to_owned();
        tx.announce(tf!("live.starting", "title" => &r.title, "note" => &note), rune::LiveRegion::Assertive);
        self.live.banner = Some(Banner { title: r.title, note, offer, until: self.clock + 45.0 });
        tx.animated();
        true
    }

    /// A game of a team there are reminders for has become close: said once, unless it's what is on. Never while its
    /// score is hidden (`Event::conceal`).
    fn close_finish(&mut self, tx: &mut Tx) -> bool {
        if self.live.banner.is_some() { return false; }
        let id = |e: &Event| format!("close|{}", e.id);
        let on = self.playing_game().map(|e| e.id.clone());
        let found = self.live.sport.events.iter().find(|e| e.live && e.close && on.as_ref() != Some(&e.id) && !self.live.reminded.contains(&id(e)) && e.sides.iter().any(|x| self.asked.teams.contains(&x.id)));
        let Some((told, banner)) = found.map(|e| (id(e), Banner {
            title: e.title.clone(), note: [t!("Close game").to_string()].into_iter().chain(e.score()).chain(e.detail.clone()).collect::<Vec<_>>().join(", "),
            offer: sport::best_offer(e).unwrap_or_default(), until: self.clock + 30.0,
        })) else { return false };
        self.live.reminded.insert(told);
        self.live.banner = Some(banner);
        tx.animated();
        true
    }
}

/// One cached stream the Multiview chooser offers: the row's words and the item core will be asked to claim.
#[derive(Clone)]
pub(crate) struct CachedRow { pub title: String, pub detail: String, pub item: Playing }

/// What one title page had that the Multiview chooser can offer: its identity and prebuilt rows, without the rest of
/// the page, so drawing the chooser only clones them.
#[derive(Clone)]
pub(crate) struct TitleStreams { key: String, tmdb: Option<i64>, show: bool, pub rows: Vec<CachedRow> }

/// The most title pages whose streams are remembered.
const TITLE_STREAMS_KEEP: usize = 24;

thread_local! {
    static TITLE_STREAMS: std::cell::RefCell<std::collections::VecDeque<TitleStreams>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

#[cfg(test)]
thread_local! { static TITLE_ROWS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Test count of chooser rows built from title pages since the last call.
#[cfg(test)]
pub(crate) fn take_title_rows_built() -> usize { TITLE_ROWS_BUILT.with(|c| c.replace(0)) }

fn same_title(a: &TitleStreams, b: &crate::Card) -> bool {
    (!a.key.is_empty() && a.key == b.key) || (a.tmdb.is_some() && a.tmdb == b.tmdb && a.show == b.show)
}

/// Remembers a title page's playable entries for the Multiview chooser. Polling clears `State::titles` while
/// something plays, and pages expire after two minutes, so only the playable parts are kept, bounded and newest
/// first, without the URLs and artwork of the page.
pub(crate) fn remember_title_page(page: &crate::TitlePage) {
    let mut rows = Vec::new();
    for copy in &page.copies {
        if copy.media_key.is_empty() { continue; }
        #[cfg(test)]
        TITLE_ROWS_BUILT.with(|c| c.set(c.get() + 1));
        let detail = if copy.version.is_empty() { copy.provider.clone() } else { copy.version.clone() };
        let play = Playing { title: page.card.title.clone(), subtitle: Some(copy.label.clone()).filter(|l| !l.is_empty()), media_key: copy.media_key.clone(), ..Default::default() };
        rows.push(CachedRow { title: format!("{} · {}", page.card.title, copy.label), detail, item: play });
    }
    for ep in &page.own {
        if ep.media_key.is_empty() { continue; }
        #[cfg(test)]
        TITLE_ROWS_BUILT.with(|c| c.set(c.get() + 1));
        let play = Playing { title: page.card.title.clone(), subtitle: Some(ep.label.clone()), media_key: ep.media_key.clone(), ..Default::default() };
        rows.push(CachedRow { title: format!("{} · {}", page.card.title, ep.label), detail: ep.name.clone().unwrap_or_default(), item: play });
    }
    if rows.is_empty() { return; }
    let entry = TitleStreams { key: page.card.key.clone(), tmdb: page.card.tmdb, show: page.card.show, rows };
    TITLE_STREAMS.with(|c| {
        let mut all = c.borrow_mut();
        all.retain(|t| !same_title(t, &page.card));
        all.push_front(entry);
        while all.len() > TITLE_STREAMS_KEEP { all.pop_back(); }
    });
}

/// The remembered titles' playable entries, newest first.
#[cfg(test)]
pub(crate) fn cached_title_streams() -> Vec<TitleStreams> { TITLE_STREAMS.with(|c| c.borrow().iter().cloned().collect()) }

#[cfg(test)]
pub(crate) fn forget_title_streams() { TITLE_STREAMS.with(|c| c.borrow_mut().clear()); }

/// Every remembered title's copies and own files as chooser rows; the same shape as the games and channels rows.
/// Rows already in `seen` are skipped before cloning.
pub(crate) fn multiview_title_streams(seen: &std::collections::HashSet<String>) -> Vec<CachedRow> {
    TITLE_STREAMS.with(|c| {
        let mut out = Vec::new();
        let all = c.borrow();
        for t in all.iter() {
            for row in &t.rows {
                if seen.contains(row.item.media_key.as_str()) { continue; }
                out.push(row.clone());
            }
        }
        out
    })
}

impl Guide {
    fn view_is_sport(&self) -> bool { self.tab() == View::Sport }

    /// On-now games that have a cached stream: the best way's first stream, as a pane item.
    pub(crate) fn multiview_games(&self) -> Vec<CachedRow> {
        self.sport.events.iter().filter(|e| e.live && !e.done).filter_map(|e| {
            let key = e.best()?.keys.first().filter(|k| !k.is_empty())?;
            let detail = e.detail.clone().or_else(|| e.detail_long.clone()).filter(|d| !d.is_empty()).unwrap_or_else(|| e.league.clone());
            Some(CachedRow { title: e.title.clone(), detail: detail.clone(),
                item: Playing { title: e.title.clone(), subtitle: Some(detail).filter(|d| !d.is_empty()), media_key: format!("live|{key}"), ..Default::default() } })
        }).collect()
    }

    /// Cached TV channels with a stream key: the TV page's cards (My TV and its country's channels), then any channel
    /// of the all-channels list whose keys are cached there or on the open channel's page; a channel only on the
    /// all-channels list uses the first streams its own card carries. A channel with no cached key needs core to list
    /// its streams first, so it waits for its page rather than being offered unplayable.
    pub(crate) fn multiview_channels(&self) -> Vec<CachedRow> {
        let now = self.now;
        let row = |name: &str, keys: &[String], on: Option<&(i64, i64, String)>| -> Option<CachedRow> {
            let key = keys.iter().find(|k| !k.is_empty())?;
            let playing = on.filter(|p| p.0 <= now && p.1 > now).map(|p| p.2.clone());
            let detail = playing.clone().unwrap_or_else(|| "Channel".into());
            let title = playing.unwrap_or_else(|| name.to_string());
            Some(CachedRow { title: name.to_string(), detail,
                item: Playing { title, subtitle: Some(name.to_string()), media_key: format!("live|{key}"), ..Default::default() } })
        };
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for cd in &self.tv.cards {
            let on = cd.on.iter().find(|p| p.0 <= now && p.1 > now);
            if let Some(r) = row(&cd.name, &cd.keys, on) { if seen.insert(r.item.media_key.clone()) { out.push(r); } }
        }
        // Only the all-channels rows need a lookup by card key; borrow the TV cards' key lists instead of copying them.
        if self.browse.cards.is_empty() { return out; }
        let mut detail_keys = Vec::new();
        if let Some(d) = &self.detail {
            if d.card.keys.is_empty() {
                for s in &d.streams {
                    #[cfg(test)]
                    COPIED_KEYS.with(|c| c.set(c.get() + 1));
                    detail_keys.push(s.key.clone());
                }
            }
        }
        let mut keys: HashMap<&str, (&str, &[String])> = HashMap::new();
        for cd in &self.tv.cards {
            #[cfg(test)]
            INDEXED_CARDS.with(|c| c.set(c.get() + 1));
            keys.entry(cd.key.as_str()).or_insert((cd.name.as_str(), cd.keys.as_slice()));
        }
        if let Some(d) = &self.detail {
            #[cfg(test)]
            INDEXED_CARDS.with(|c| c.set(c.get() + 1));
            let ks = if d.card.keys.is_empty() { detail_keys.as_slice() } else { d.card.keys.as_slice() };
            keys.entry(d.card.key.as_str()).or_insert((d.card.name.as_str(), ks));
        }
        for c in &self.browse.cards {
            let (name, keys) = match keys.get(c.mark.key.as_str()) {
                Some((name, keys)) => (*name, *keys),
                None if !c.keys.is_empty() => (c.mark.name.as_str(), c.keys.as_slice()),
                None => continue,
            };
            if let Some(r) = row(name, keys, c.now.as_ref()) { if seen.insert(r.item.media_key.clone()) { out.push(r); } }
        }
        out
    }
}

#[cfg(test)]
thread_local! {
    static INDEXED_CARDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COPIED_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test counts of cards indexed for the browse lookup and stream keys copied from the open card, since the last call.
#[cfg(test)]
pub(crate) fn take_channel_work() -> (usize, usize) {
    (INDEXED_CARDS.with(|c| c.replace(0)), COPIED_KEYS.with(|c| c.replace(0)))
}

#[cfg(test)]
impl Guide {
    /// Test fixture: on-now games each with one stream key `(title, key)`.
    pub(crate) fn test_multiview_games(&mut self, games: &[(&str, &str)]) {
        self.sport.events = games.iter().map(|(title, key)| Event {
            id: (*title).into(), title: (*title).into(), live: true,
            ways: vec![Way { title: "Event stream".into(), keys: vec![(*key).into()], ..Default::default() }], ..Default::default()
        }).collect();
        self.sport.loaded = true;
        self.sport_pending = false;
        self.sport_at = f64::MAX;
    }

    /// Test fixture: TV cards `(channel name, channel key, stream key, now)` cached as the TV page holds them.
    pub(crate) fn test_multiview_channels(&mut self, cards: &[(&str, &str, &str, &str)]) {
        self.now = 1_000;
        self.tv.cards = cards.iter().map(|(name, ch, key, on)| Card {
            key: (*ch).into(), name: (*name).into(), keys: vec![(*key).into()],
            on: vec![(0, i64::MAX, (*on).into())], ..Default::default()
        }).collect();
        self.tv.loaded = true;
        self.tv_pending = false;
        self.tv_at = f64::MAX;
    }

    /// Test fixture: the all-channels list as `(channel key, name)` rows.
    pub(crate) fn test_multiview_browse(&mut self, cards: &[(&str, &str)]) {
        self.browse.cards = cards.iter().map(|(key, name)| Listed {
            mark: Mark { key: (*key).into(), name: (*name).into(), ..Default::default() }, ..Default::default()
        }).collect();
    }

    /// Test fixture: the all-channels list as `(channel key, name, stream keys)` rows.
    pub(crate) fn test_multiview_browse_keys(&mut self, cards: &[(&str, &str, &[&str])]) {
        self.browse.cards = cards.iter().map(|(key, name, keys)| Listed {
            mark: Mark { key: (*key).into(), name: (*name).into(), ..Default::default() },
            keys: keys.iter().map(|k| (*k).to_string()).collect(), ..Default::default()
        }).collect();
    }

    /// Test fixture: the open channel's page, its card without keys and these stream keys.
    pub(crate) fn test_multiview_detail(&mut self, name: &str, key: &str, streams: &[&str]) {
        self.detail = Some(Detail {
            card: Card { key: key.into(), name: name.into(), ..Default::default() },
            streams: streams.iter().map(|k| Stream { key: (*k).into(), ..Default::default() }).collect(),
            ..Default::default()
        });
    }
}

/// A list has the keys: of days or groups, of streams, or of what's on.
pub(super) fn list_open(s: &State) -> bool { s.live.picker.is_some() || s.live.sheet.is_some() }

#[cfg(test)]
pub(super) fn watch_these(s: &mut State, offer: Offer) { s.watch_offer(&offer); }

/// "76ers at Lakers is starting", over any page and the player.
pub(super) fn banner(s: &State, w: f32) -> Option<El> {
    let b = s.live.banner.as_ref()?;
    let offer = b.offer.clone();
    let wide = (w - 32.0).min(460.0);
    let mut r = glass(row().key("live-banner").w(wide).min_h(60.0).py(10.0).pl(18.0).pr(10.0).gap(12.0).radius(18.0).items_center(), 32.0, 0.8).border(1.0, white(0.18))
        .child(col().grow(1.0).shrink().gap(2.0).child(label(b.title.clone(), 15.0, 600.0, c(INK)).truncate()).child(label(b.note.clone(), 13.0, 400.0, c(DIM)).truncate()));
    if offer.count() > 0 {
        r = r.child(pick("banner-watch".into(), t!("Watch"), true).stop().on_press(move |s: &mut State| { s.live.banner = None; s.switching(|s| s.watch_offer(&offer)); }));
    }
    r = r.child(el().key("banner-close").role("button").label(t!("Dismiss")).size(36.0, 36.0).radius(18.0).center().hover_fill(white(0.14)).cursor(Cursor::Pointer).help(t!("Dismiss"))
        .child(icon(&icons::CLOSE, 16.0).color(white(0.8))).press_fill(white(0.24)).stop().on_press(|s: &mut State| s.live.banner = None));
    Some(el().key("live-banner-at").pin(Some(((w - wide) / 2.0).max(16.0)), Some(status_bar() + 18.0), None, None).child(r))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec};

    fn runtime(view: View, (w, h): (f32, f32), fill: impl FnOnce(&mut Guide)) -> rune::Runtime<State> {
        let app = App::new(AppSpec::without_init("t", (w, h), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = Dest::Live;
        s.live.now = now();
        fill(&mut s.live);
        s.live.view = view;
        let mut rt = rune::Runtime::new(s, crate::ui::view, (w, h), rune::Env::new(true, 1.0));
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn live_back_view(_: &State, _: &mut rune::Cx<State>) -> El { parts::back_button(false) }

    /// Live TV's Back control names the same key as the other back controls on a computer, and just its words elsewhere.
    #[test]
    fn the_live_back_control_names_its_key_only_on_a_computer() {
        let app = App::new(AppSpec::without_init("t", (120.0, 120.0), live_back_view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let mut rt = rune::Runtime::new(s, live_back_view, (120.0, 120.0), rune::Env::new(true, 1.0));
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        let help = rt.elements().into_iter().find_map(|e| if e.key.as_deref() == Some("live-back") { e.help } else { None });
        let want = if desktop_layout() { format!("Back ({})", crate::ui::shortcuts::key_of(crate::ui::shortcuts::Do::Close)) } else { "Back".to_string() };
        assert_eq!(help, Some(want));
    }

    fn browse(n: usize) -> Browse {
        let card = |i: usize| serde_json::json!({ "key": format!("GB:{i}"), "name": format!("Channel {i}"), "genre": "entertainment", "main": false, "streams": 2, "now": [0, 1, "A programme"] });
        let mut b: Browse = serde_json::from_value(serde_json::json!({ "region": "GB", "homes": 1, "countries": [{ "code": "GB", "name": "United Kingdom" }], "cards": (0..n).map(card).collect::<Vec<_>>() })).unwrap();
        b.sort();
        b.loaded = true;
        b
    }

    /// A search's results are one page wherever it was typed: the kind core puts first is first, and Back from a game is
    /// the results again.
    #[test]
    fn a_search_shows_every_kind_and_comes_back_from_a_game() {
        let size = if on_tv() { (960.0, 540.0) } else if compact() { (412.0, 900.0) } else { (1400.0, 900.0) };
        for from in [Dest::Live, Dest::Home, Dest::Library] {
            let mut rt = runtime(View::Sport, size, |_| {});
            rt.update(move |s, _| {
                let found: crate::Found = serde_json::from_value(serde_json::json!({
                    "order": ["games", "titles", "channels"],
                    "titles": (0..40).map(|n| serde_json::json!({ "key": format!("movie:{n}"), "title": format!("Film {n}"), "tmdb": n + 1, "show": n % 2 == 1 })).collect::<Vec<_>>(),
                    "games": [{ "id": "g1", "title": "A v B", "league": "NBA", "live": true, "ways": 2, "start": 5, "allDay": false, "sides": [{ "name": "Cavaliers", "logo": null }, { "name": "Heat", "logo": null }] }],
                    "channels": [{ "key": "US:espn", "name": "ESPN", "country": "United States", "logo": null, "keys": ["p|1"], "on": null }],
                })).unwrap();
                s.dest = from;
                s.query = rune::TextEdit::new("cav");
                s.searched = "cav".into();
                s.found = found;
                s.results = Some(std::mem::take(&mut s.found.titles));
            });
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            let top = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).unwrap_or_else(|| panic!("{from:?}: no {key}")).0;
            let game = top(&rt, "found-game-0");
            assert!(game[1] < top(&rt, "search-0-movie:0")[1], "{from:?}: a team first");
            assert!(rt.presented("search-type-3").is_some() && rt.presented("search-type-0").is_some(), "{from:?}: what is looked through");
            // One kind alone.
            rt.update(|s, _| s.search_type = 3);
            for _ in 0..60 { rt.frame(1.0 / 60.0); }
            assert_eq!(["found-channel-0", "found-game-0", "search-0-movie:0"].map(|k| rt.presented(k).is_some()), [true, false, false], "{from:?}: channels alone");
            rt.update(|s, _| s.search_type = 0);
            for _ in 0..60 { rt.frame(1.0 / 60.0); }
            let game = top(&rt, "found-game-0");
            rt.pointer_move(game[0] + 30.0, game[1] + 30.0);
            rt.pointer_down(game[0] + 30.0, game[1] + 30.0);
            rt.pointer_up(game[0] + 30.0, game[1] + 30.0);
            for _ in 0..60 { rt.frame(1.0 / 60.0); }
            assert_eq!((rt.state.dest, rt.state.live.route(), rt.state.searched.as_str()), (Dest::Live, "game-g1".to_string(), ""), "{from:?}");
            rt.update(|s, tx| assert!(s.live_back(tx)));
            assert!(rt.state.dest == from && rt.state.query.text == "cav", "{from:?}: back to what was typed");
        }
    }

    /// Search is a page of its own as soon as it's opened, over whatever was there, and leaving it is back to that.
    #[test]
    fn a_search_opens_its_page_and_goes_back_to_what_it_was_over() {
        let size = if on_tv() { (960.0, 540.0) } else if compact() { (412.0, 900.0) } else { (1400.0, 900.0) };
        for (from, owns) in [(Dest::Home, true), (Dest::Movies, true), (Dest::Live, true), (Dest::Library, true), (Dest::Library, false)] {
            let mut rt = runtime(View::Sport, size, |_| {});
            rt.hooks.on_key_capture = Some(crate::on_key);
            let title = crate::Card { key: "movie:900".into(), title: "The one open".into(), ..Default::default() };
            let under = title.clone();
            rt.update(move |s, tx| {
                s.dest = from;
                let mut library = crate::Library::default();
                if owns { library.owned = vec![crate::Card { key: "own:1".into(), title: "Mine".into(), owned: true, ..Default::default() }]; }
                s.library = Some(library);
                if from == Dest::Movies { s.open = vec![crate::Open { card: under, page: None, season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None }]; }
                if on_tv() { s.open_tv_search(tx); } else { s.begin_search(); }
            });
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            let mine = u8::from(from == Dest::Library && owns);
            if !on_tv() || from != Dest::Movies {
                assert!(rt.presented("search-type-0").is_some() && rt.presented("search-type-5").is_some(), "{from:?}: before anything is typed");
            }
            assert_eq!(rt.state.search_scope, mine, "{from:?}: one's own files first in the Library only, and only with some");
            if on_tv() { continue; }
            // Nothing of one's own is called that, but it's elsewhere.
            rt.update(|s, _| { s.query = rune::TextEdit::new("film"); found_things(s); s.search_whole = true; s.bump_listing_rev(); });
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            assert_eq!(rt.presented("search-elsewhere").is_some(), mine == 1, "{from:?}");
            assert!(rt.presented(if mine == 1 { "search-else-0-movie:0" } else { "search-0-movie:0" }).is_some(), "{from:?}: found all the same");
            if from == Dest::Live { assert!(rt.presented("found-channel-0").unwrap().0[1] < rt.presented("search-0-movie:0").unwrap().0[1], "channels first in Live TV"); }
            rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() });
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            assert!(rt.state.search_closed() && rt.state.query.text.is_empty() && rt.state.dest == from, "{from:?}: one step out");
            assert_eq!(rt.state.open.last().map(|o| o.card.key.as_str()), (from == Dest::Movies).then_some("movie:900"), "{from:?}: the title it was over");
            // Another page is gone to without the search.
            rt.update(|s, tx| { s.begin_search(); s.query = rune::TextEdit::new("film"); s.select(Dest::Shows, tx); });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert!(rt.state.dest == Dest::Shows && rt.state.search_closed(), "{from:?}: the page picked, not a search over it");
        }
    }

    /// The TV page says whose channels it shows and where to choose others, on a phone too, and one with none of its own
    /// channels on still leads to choosing them.
    #[test]
    fn the_tv_page_leads_to_its_countries() {
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) };
        let mut rt = runtime(View::Tv, size, |g| {
            g.tv = serde_json::from_value(serde_json::json!({ "regions": ["GB", "US"], "mine": true, "cards": [{ "key": "GB:one", "name": "One", "keys": ["p|1"] }], "news": [0] })).unwrap();
            (g.tv.loaded, g.tv_at) = (true, f64::MAX);
        });
        let edit = rt.presented("tv-edit").expect("choosing your own channels").0;
        let whose = rt.presented("tv-regions").expect("whose channels").0;
        if crate::ui::forced_phone() { assert!(edit[3] >= TOUCH && whose[3] >= TOUCH && whose[0] + whose[2] <= size.0, "{edit:?} {whose:?}"); }
        let (x, y) = (whose[0] + whose[2] / 2.0, whose[1] + whose[3] / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.live.view == View::Choose);
    }

    /// The guide's own controls fit across a narrow phone, whatever the list of channels is called.
    #[test]
    fn a_guides_controls_fit_a_phone() {
        if !crate::ui::forced_phone() { return; }
        let mut rt = runtime(View::Guide, (360.0, 780.0), |g| {
            g.group = Group::Category("Entertainment and general interest channels".into());
        });
        rt.update(|_, tx| tx.instant());
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        let last = (0..).map_while(|n| rt.presented(["guide-group", "guide-0"].get(n)?).map(|r| r.0)).collect::<Vec<_>>();
        assert!(last.len() == 2 && last.iter().all(|r| r[3] >= TOUCH), "{last:?}");
        // "Now" has the arrow to later after it.
        assert!(last[1][0] + last[1][2] + 8.0 + TOUCH <= 360.0, "{last:?}");
    }

    /// A channel a search found lists its streams when it's held, as a channel does everywhere else.
    #[test]
    fn a_found_channel_lists_its_streams() {
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) };
        let mut rt = runtime(View::Sport, size, |_| {});
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        rt.update(|s, _| { s.dest = Dest::Home; s.query = rune::TextEdit::new("espn"); found_things(s); s.search_type = 3; });
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        let at = rt.presented("found-channel-0").expect("it's there").0;
        let (x, y) = (at[0] + at[2] / 2.0, at[1] + at[3] / 2.0);
        if on_tv() {
            rt.update(|_, tx| tx.focus_when_shown("found-channel-0", true));
            for _ in 0..10 { rt.frame(1.0 / 60.0); }
            rt.key(rune::KeyEvent { key: rune::Key::ContextMenu, mods: Default::default() });
        } else {
            rt.pointer_move(x, y);
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
        }
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.play.is_none() && rt.state.live.sheet.is_some());
        assert!(rt.presented("sheet-row-0").is_some(), "over the search's results, where it was asked for");
        // Back closes only the list.
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() });
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert!(!rt.state.live.listing() && rt.state.query.text == "espn");
        if on_tv() { assert_eq!(rt.core().focused_key().as_deref(), Some("found-channel-0")); }
    }

    fn found_things(s: &mut State) {
        let found: crate::Found = serde_json::from_value(serde_json::json!({
            "order": ["titles", "games", "channels"],
            "titles": (0..12).map(|n| serde_json::json!({ "key": format!("movie:{n}"), "title": format!("Film {n}"), "tmdb": n + 1, "show": false })).collect::<Vec<_>>(),
            "channels": [{ "key": "US:espn", "name": "ESPN", "country": "United States", "logo": null, "keys": ["p|1"], "on": null }],
        })).unwrap();
        s.found = found;
        s.results = Some(std::mem::take(&mut s.found.titles));
        s.searched = s.query.text.clone();
    }

    /// A show you're in the middle of is found as that, with its episode, and not a second time among the posters.
    #[test]
    fn a_search_finds_what_you_are_watching_as_that() {
        let mut rt = runtime(View::Sport, if on_tv() { (960.0, 540.0) } else if compact() { (412.0, 900.0) } else { (1400.0, 900.0) }, |_| {});
        rt.update(|s, _| {
            s.dest = Dest::Home;
            s.query = rune::TextEdit::new("film");
            found_things(s);
            let card = s.results.as_ref().unwrap()[2].clone();
            // The same title under another key, as a file of your own is.
            s.watching = vec![Watching { key: "w".into(), identity: "w".into(), card: crate::Card { key: "own:2".into(), ..card }, name: "Film 2".into(), detail: Some("S3 E5".into()), progress: 0.4, ..Default::default() }];
        });
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        let key = watching_key(&rt.state.watching[0], 0);
        let top = |k: &str| rt.presented(k).map(|r| r.0[1]);
        let going = top(&format!("{key}-episode")).or_else(|| top(&format!("{key}-poster"))).or_else(|| top(&key)).expect("its own card");
        assert!(going < top("search-0-movie:0").expect("the other films"), "over the others");
        assert!(rt.presented("search-1-movie:1").is_some() && rt.presented("search-2-movie:2").is_none(), "and only there");
    }

    /// The films and shows are up first, and stay where they are when games, channels and people come after them.
    #[test]
    fn a_searchs_titles_stay_put_when_the_rest_comes() {
        let mut rt = runtime(View::Sport, if on_tv() { (960.0, 540.0) } else if compact() { (412.0, 900.0) } else { (1400.0, 900.0) }, |_| {});
        rt.update(|s, _| { s.dest = Dest::Home; s.query = rune::TextEdit::new("film"); found_things(s); s.found = Default::default(); });
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        let before = rt.presented("search-0-movie:0").expect("shown before core says which kind is first").0;
        rt.update(|s, _| { found_things(s); s.bump_listing_rev(); });
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        assert_eq!(before, rt.presented("search-0-movie:0").unwrap().0);
    }

    /// Ctrl+F is the search box, from any page.
    #[test]
    fn ctrl_f_goes_to_the_search() {
        if on_tv() { return; }
        for dest in [Dest::Home, Dest::Movies, Dest::Library, Dest::Settings] {
            let mut rt = runtime(View::Sport, if compact() { (412.0, 900.0) } else { (1400.0, 900.0) }, |_| {});
            rt.hooks.on_key_capture = Some(crate::on_key);
            rt.update(move |s, _| s.dest = dest);
            for _ in 0..10 { rt.frame(1.0 / 60.0); }
            rt.key(rune::KeyEvent { key: rune::Key::Command('f'), mods: rune::Mods { ctrl: true, cmd: true, ..Default::default() } });
            for _ in 0..10 { rt.frame(1.0 / 60.0); }
            assert!(rt.core().focused_key().as_deref() == Some("search"), "{dest:?}: {:?}", rt.core().focused_key());
            rt.key_up(rune::KeyEvent { key: rune::Key::Command('f'), mods: Default::default() });
            rt.key(rune::KeyEvent { key: rune::Key::Command('3'), mods: rune::Mods { ctrl: true, cmd: true, ..Default::default() } });
            for _ in 0..3 { rt.frame(1.0 / 60.0); }
            assert_eq!(rt.state.dest, Dest::ALL[2], "from {dest:?}");
        }
    }

    /// A TV's search: its keys beside the results, Right and Done to the first of them, Back to the keys and then out.
    #[test]
    fn a_tvs_search_is_typed_beside_what_it_finds() {
        if !on_tv() { return; }
        let mut rt = runtime(View::Sport, (960.0, 540.0), |_| {});
        rt.hooks.on_key_capture = Some(crate::on_key);
        let settle = |rt: &mut rune::Runtime<State>| for _ in 0..30 { rt.frame(1.0 / 60.0); };
        let focused = |rt: &rune::Runtime<State>| rt.core().focused_key().unwrap_or_default().to_string();
        // Arrows closer together than a thumb can press them are dropped, by the real clock.
        let press = |rt: &mut rune::Runtime<State>, key: rune::Key| {
            std::thread::sleep(std::time::Duration::from_millis(90));
            rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
            rt.key_up(rune::KeyEvent { key, mods: Default::default() });
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
        };
        rt.update(|s, tx| { s.dest = Dest::Home; s.open_tv_search(tx); });
        settle(&mut rt);
        assert_eq!(focused(&rt), "kb-a");
        press(&mut rt, rune::Key::Right);
        press(&mut rt, rune::Key::Enter);
        assert_eq!(rt.state.query.text, "b");
        rt.update(|s, _| found_things(s));
        settle(&mut rt);
        let (key, card) = (rt.presented("kb-f").expect("the keys stay").0, rt.presented("search-0-movie:0").expect("the first film").0);
        assert!(key[0] + key[2] <= card[0] && card[1] < 300.0, "beside each other: {key:?} {card:?}");
        assert!(rt.presented("kb-done").unwrap().0[1] + 36.0 <= 540.0, "all of the keys are on the screen");
        // Along the row of keys and into the results.
        for _ in 0..5 { press(&mut rt, rune::Key::Right); }
        assert!(!focused(&rt).starts_with("kb-"), "{}", focused(&rt));
        press(&mut rt, rune::Key::Escape);
        assert_eq!(focused(&rt), "kb-a", "Back is the keys");
        rt.update(|_, tx| tx.focus("kb-done", true));
        settle(&mut rt);
        press(&mut rt, rune::Key::Enter);
        assert_eq!(focused(&rt), "search-0-movie:0", "Done is the first result");
        press(&mut rt, rune::Key::Escape);
        press(&mut rt, rune::Key::Escape);
        assert!(!rt.state.tv_keys && rt.state.query.text.is_empty(), "and Back again is out of it");
    }

    /// A live stream that can be gone back in has a short bar that ends at Live; a recorded channel has its programme
    /// instead, from its start, and Live to come back by.
    #[cfg(not(engine))]
    #[test]
    fn a_live_player_goes_back_in_what_there_is() {
        for (w, h) in [(420.0, 279.0), (820.0, 500.0), (1500.0, 850.0)] {
            crate::HELD.set(Some((0.0, 200.0)));
            let open = |archive: bool| {
                let mut rt = runtime(View::Sport, (w, h), |_| {});
                rt.update(move |s, _| {
                    let offer = Offer { title: "One".into(), ways: vec![("One".into(), vec!["p|1".into()])], game: None, channel: Some("one".into()) };
                    s.watch_offer(&offer);
                    let t = now();
                    s.live.watching = Some(Card { key: "one".into(), name: "One".into(), keys: vec!["p|1".into()], on: vec![(t - 40 * MIN, t + 20 * MIN, "News".into())], archive: archive.then(|| ("p|9".into(), 3)), ..Default::default() });
                    s.live.watching_for = "p|1".into();
                    let p = s.play.as_mut().unwrap();
                    (p.opened, p.offset, p.shown_until) = (true, 140.0, f64::MAX);
                });
                for _ in 0..30 { rt.frame(1.0 / 60.0); }
                rt
            };
            let at = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).map(|r| r.0);
            let rt = open(false);
            let (bar, live) = (at(&rt, "seek").expect("its bar"), at(&rt, "player-live").expect("Live"));
            assert!(bar[2] <= 320.0 && bar[0] + bar[2] <= live[0] && live[0] + live[2] <= w, "{w}: {bar:?} {live:?}");
            assert!(at(&rt, "rewind").is_some() || w < 500.0);
            assert_eq!(rt.state.play.as_ref().unwrap().behind(0.0).map(f64::round), Some(60.0));
            let opened = now();
            let mut rt = open(true);
            assert!(at(&rt, "seek").is_none(), "{w}: one bar, not two");
            let (bar, start) = (at(&rt, "programme-bar").expect("its programme"), at(&rt, "player-start").expect("From the start"));
            assert!(bar[0] >= 0.0 && bar[0] + bar[2] <= w && start[0] + start[2] <= w, "{w}: {bar:?} {start:?}");
            let press = |rt: &mut rune::Runtime<State>, x: f32, y: f32| { rt.pointer_move(x, y); rt.pointer_down(x, y); rt.pointer_up(x, y); for _ in 0..20 { rt.frame(1.0 / 60.0); } };
            press(&mut rt, start[0] + 10.0, start[1] + start[3] / 2.0);
            let key = rt.state.play.as_ref().unwrap().item.media_key.clone();
            assert!(key.starts_with("past|p|9|"), "{key}");
            crate::HELD.set(None);
            rt.update(|s, _| s.go_live());
            assert_eq!(rt.state.play.as_ref().unwrap().item.media_key, "live|p|1");
            // Ten minutes ago, half an hour in: and as much more as this window has been open, long on a busy computer.
            rt.update(|s, _| { s.live.watching_for = "p|1".into(); s.go_in_programme(now() - 10 * MIN); });
            let p = rt.state.play.as_ref().unwrap();
            assert!(p.is_past() && p.item.start.is_some_and(|ms| (30 * MIN - 2000..=30 * MIN + 2000 + now() - opened).contains(&ms)), "{:?}", p.item.start);
        }
    }

    /// While a game is played its card still says how each side has been going, and a way with nothing on it isn't offered
    /// among the best: it's named, and stays in the list of all of them.
    #[test]
    fn a_live_game_keeps_its_history_and_hides_what_isnt_on() {
        let open = |checked: Option<bool>| runtime(View::Sport, (1400.0, 900.0), |g| {
            let side = |n: i64| Club { id: format!("nba:{n}"), name: format!("Side {n}"), short: format!("Side {n}"), score: Some("50".into()), lines: vec!["25".into(); 2], ..Default::default() };
            let way = |t: &str, checked| Way { title: t.into(), keys: vec![format!("p|{t}")], count: 1, checked, ..Default::default() };
            g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), teams: true, ..Default::default() }], ..Default::default() };
            g.sport.events = vec![Event { id: "a".into(), sport: "nba".into(), title: "One at Two".into(), start: g.now - HOUR, days: 1, live: true, sides: vec![side(1), side(2)],
                ways: vec![way("NBA", Some(true)), way("TSN", None), way("PASS", checked)], ..Default::default() }];
            g.sport_at = f64::MAX;
            g.chosen = Some("a".into());
            let form = || (0..5).map(|_| PastGame { result: "W".into(), score: "108-100".into(), opponent: "BOS".into(), ..Default::default() }).collect();
            let half = |n: i64| GameSide { id: format!("nba:{n}"), form: form(), ..Default::default() };
            g.details.insert("a".into(), (f64::MAX, Some(GameDetail { sides: vec![half(1), half(2)], meetings: 4, met: vec![Met { at: g.now - 20 * DAY, scores: vec![("nba:2".into(), "115".into()), ("nba:1".into(), "97".into())] }] })));
        });
        let rt = open(Some(false));
        assert!(rt.presented("outlook").is_some_and(|r| r.0[3] > 60.0), "its history shows");
        assert!(rt.presented("way-1").is_some() && rt.presented("way-2").is_none(), "what isn't on is left out");
        assert!(rt.presented("ways-streams").is_some());
        assert!(open(None).presented("way-2").is_some(), "one nobody has looked at is still offered");
    }

    fn a_game(ways: Vec<Way>) -> Event { Event { id: "a".into(), sport: "nba".into(), title: "One at Two".into(), start: now() - MIN, days: 1, live: true, ways, ..Default::default() } }
    fn a_way(title: &str, keys: &[&str]) -> Way { Way { title: title.into(), keys: keys.iter().map(|k| k.to_string()).collect(), count: keys.len(), ..Default::default() } }

    /// Core has said which channel the stream is of (none, unless the test says), and it wouldn't play.
    fn fails(rt: &mut rune::Runtime<State>, nothing: &'static str) {
        rt.update(move |s, tx| {
            s.live.heard_for = s.live_key().unwrap().to_string();
            let p = s.play.as_mut().unwrap();
            (p.error, p.nothing) = (Some("Couldn't play this (This stream was not found (404))".into()), nothing);
            s.next_copy(tx);
        });
    }
    fn on(rt: &rune::Runtime<State>) -> String { rt.state.live_key().unwrap().to_string() }

    /// A page of Live TV looked at before there was a playlist said that there is nothing, and was good for five minutes.
    #[test]
    fn other_playlists_have_live_tv_ask_again() {
        let mut rt = runtime(View::Channels, (960.0, 540.0), |_| {});
        let row = |uid: &str| crate::model::PlaylistRow { uid: uid.into(), enabled: true, ..Default::default() };
        let mut due = |rows: Vec<crate::model::PlaylistRow>| {
            (rt.state.live.browse_at, rt.state.live.tv_at) = (300.0, 300.0);
            rt.state.take_playlists(rows);
            (rt.state.live.browse_at, rt.state.live.tv_at)
        };
        assert_eq!(due(vec![]), (300.0, 300.0), "the first time they're read nothing has changed");
        assert_eq!(due(vec![row("a")]), (0.0, 0.0));
        assert_eq!(due(vec![row("a")]), (300.0, 300.0), "the same ones");
        assert_eq!(due(vec![]), (0.0, 0.0), "taken away");
    }

    /// A game with one stream and nothing on it: the player says so, when the game began, and what else there is to do.
    #[test]
    fn a_game_whose_only_stream_has_nothing_on_says_so() {
        let _locale = crate::i18n::lock_locale();
        for (w, h) in [(390.0, 780.0), (960.0, 540.0)] {
            let mut rt = runtime(View::Sport, (w, h), |g| { g.sport.events = vec![a_game(vec![a_way("Event stream", &["p|1"])])]; g.sport_at = f64::MAX; });
            rt.update(|s, _| { let offer = s.live.event("a").and_then(sport::best_offer).unwrap(); s.watch_offer(&offer); });
            fails(&mut rt, "nothing");
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            let words = rt.state.play.as_ref().unwrap().error.clone().unwrap();
            let start = rt.state.live.event("a").unwrap().start;
            assert!(words.starts_with("This game’s stream has nothing on it right now."), "{words}");
            assert!(words.ends_with(&format!("The game began at {}.", clock(start))) || day_of(start) != day_of(now()), "{words}");
            for key in ["retry-playback", "error-on-now", "error-game"] {
                let r = rt.presented(key).unwrap_or_else(|| panic!("{w}: {key}")).0;
                assert!(r[0] >= 0.0 && r[0] + r[2] <= w, "{w} {key}: {r:?}");
            }
            assert!(rt.presented("error-streams").is_none(), "there is no other to choose");
            assert_eq!(player::way_out(&rt.state), "error-on-now");
            if on_tv() { assert_eq!(rt.core().focused_key().as_deref(), Some("error-on-now")); }
        }
    }

    /// Each stream is tried once, the sound stays as it was, and Retry begins with the first again.
    #[test]
    fn a_game_goes_through_all_its_streams() {
        let _locale = crate::i18n::lock_locale();
        let ways = vec![a_way("NBA", &["p|1", "p|2"]), a_way("TSN", &["p|3", "p|1"])];
        let mut rt = runtime(View::Sport, (960.0, 540.0), |g| { g.sport.events = vec![a_game(ways)]; g.sport_at = f64::MAX; });
        rt.update(|s, _| { let offer = s.live.event("a").and_then(sport::best_offer).unwrap(); s.watch_offer(&offer); s.play.as_mut().unwrap().muted = true; });
        fails(&mut rt, "clip");
        assert_eq!((on(&rt).as_str(), rt.state.live.given_up.len(), rt.state.live.spare.len()), ("p|2", 1, 1), "2 of 3");
        // Named for the game only now.
        rt.update(|s, _| s.live.sport.events[0].ways.push(a_way("Event stream", &["p|4"])));
        fails(&mut rt, "nothing");
        fails(&mut rt, "nothing");
        assert_eq!(on(&rt), "p|4");
        assert!(rt.state.play.as_ref().unwrap().muted);
        fails(&mut rt, "nothing");
        assert!(rt.state.live.gave_out);
        assert!(rt.state.play.as_ref().unwrap().error.as_deref().unwrap().starts_with("None of the 4 streams tried has this game on right now."));
        rt.update(|s, _| s.play_again());
        assert_eq!((on(&rt).as_str(), rt.state.live.spare.len(), rt.state.live.gave_out), ("p|1", 3, false));
    }

    /// A channel pressed in the guide is one stream. Its others follow once core has listed them, and nothing is said before.
    #[test]
    fn a_guides_channel_has_its_other_streams_behind_it() {
        let _locale = crate::i18n::lock_locale();
        let mut rt = runtime(View::Guide, (960.0, 540.0), |g| g.data.channels = vec![Channel { key: "p|1".into(), name: "One".into(), category: "News".into(), logo: None, favourite: false, schedule: None, saved_order: None, group: None, header: false }]);
        rt.update(|s, tx| {
            s.tune_channel(0);
            s.live.heard_for.clear();
            s.play.as_mut().unwrap().error = Some("Couldn't play this (HTTP 403)".into());
            assert!(!s.next_copy(tx) && !s.live.gave_out && player::moving_on(s, s.play.as_ref().unwrap()));
        });
        let listed = || serde_json::from_value(serde_json::json!([{ "key": "p|1", "region": "GB" }, { "key": "p|2", "region": "GB", "seen": { "ok": false } }, { "key": "p|3", "region": "GB" }, { "key": "p|4", "region": "US" }])).unwrap();
        for key in ["p|3", "p|2"] {
            rt.update(move |s, _| s.live.streams = listed());
            fails(&mut rt, "");
            assert_eq!(on(&rt), key);
        }
        fails(&mut rt, "");
        assert_eq!(rt.state.play.as_ref().unwrap().error.as_deref(), Some("None of the 3 streams tried would play."));
        assert_eq!(player::way_out(&rt.state), "error-streams", "another country's is left to choose");
    }

    /// One the provider is too busy for keeps its turn, until it is plain that only this one isn't let through.
    #[test]
    fn a_busy_provider_uses_up_no_streams() {
        let mut rt = runtime(View::Sport, (960.0, 540.0), |_| {});
        rt.update(|s, _| s.watch_keys("One", "", &["p|1".into(), "p|2".into()]));
        rt.update(|s, tx| {
            let p = s.play.as_mut().unwrap();
            (p.error, p.retry_at) = (Some("The provider is busy".into()), 10.0);
            p.waits = Some(crate::in_use::Waiting::sample("free", None, 0.0));
            assert!(!p.gave_up() && p.waits.as_ref().unwrap().only_this(31.0));
            assert!(s.next_copy(tx) && s.live_key() == Some("p|2"));
            // The one that is opening now isn't given up on.
            assert!(!s.next_copy(tx) && !s.live.gave_out && s.live.given_up.len() == 1);
        });
    }

    /// After a replay come its other replays, not the channels it was on.
    #[test]
    fn a_replay_is_followed_by_replays() {
        let replay = |t: &str, keys: &[&str]| Way { replay: true, ..a_way(t, keys) };
        let e = Event { done: true, live: false, ..a_game(vec![a_way("TSN", &["p|1"]), replay("Full game", &["p|2"]), replay("Again", &["p|3"])]) };
        let keys = |tried: &str| sport::others(&e, &[tried.to_string()]).into_iter().map(|x| x.1).collect::<Vec<String>>();
        assert_eq!(keys("p|2"), ["p|3"]);
        assert!(keys("p|1").is_empty());
    }

    /// In a small window the player's row has no volume slider: its button opens one. In a wide one it mutes, as before.
    #[test]
    fn a_small_player_opens_its_volume() {
        if !crate::ui::on_computer() { return; }
        let open = |w: f32, h: f32| {
            let mut rt = runtime(View::Sport, (w, h), |_| {});
            rt.update(|s, _| { s.play(crate::Playing { media_key: "live|p|1".into(), title: "A game".into(), ..Default::default() }, vec![]); s.play.as_mut().unwrap().volume = 0.5; });
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
            rt
        };
        let press = |rt: &mut rune::Runtime<State>, x: f32, y: f32, to: f32| {
            rt.pointer_down(x, y);
            rt.frame(1.0 / 60.0);
            if to != y { rt.pointer_move(x, to); rt.frame(1.0 / 60.0); }
            rt.pointer_up(x, to);
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
        };
        for (w, h) in [(420.0, 279.0), (640.0, 400.0), (820.0, 500.0)] {
            let mut rt = open(w, h);
            let button = rt.presented("player-mute").expect("the button is there").0;
            press(&mut rt, button[0] + button[2] / 2.0, button[1] + button[3] / 2.0, button[1] + button[3] / 2.0);
            assert!(!rt.state.play.as_ref().unwrap().muted, "{w}: it opens, and doesn't mute");
            let slider = rt.presented("volume-menu-slider").expect("the slider opened").0;
            let menu = rt.presented("volume-menu").unwrap().0;
            assert!(menu[0] >= 0.0 && menu[1] >= 0.0 && menu[1] + menu[3] <= button[1] && menu[0] + menu[2] <= w, "{w}: {menu:?} over {button:?}");
            let x = slider[0] + slider[2] / 2.0;
            press(&mut rt, x, slider[1] + slider[3] / 2.0, slider[1] + slider[3] - 2.0);
            assert_eq!(rt.state.play.as_ref().unwrap().volume, 0.0, "{w}: the foot is silent");
            press(&mut rt, x, slider[1] + slider[3] - 10.0, slider[1] + 2.0);
            let p = rt.state.play.as_ref().unwrap();
            assert_eq!(p.volume, p.volume_max(), "{w}: the top is loudest");
            press(&mut rt, w - 3.0, 3.0, 3.0);
            assert!(rt.presented("volume-menu").is_none() && rt.state.play.is_some(), "{w}: a press elsewhere closes it");
        }
        let mut rt = open(1500.0, 850.0);
        let button = rt.presented("player-mute").unwrap().0;
        press(&mut rt, button[0] + 5.0 + button[2] / 3.0, button[1] + button[3] / 2.0, button[1] + button[3] / 2.0);
        assert!(rt.state.play.as_ref().unwrap().muted && rt.presented("volume-menu").is_none());
    }

    /// Hidden, a game says nothing of how it's going; asked for, it's all back.
    #[test]
    fn a_hidden_score_comes_back_whole() {
        let side = |score: &str| Club { score: Some(score.into()), lines: vec!["30".into()], ..Default::default() };
        let mut e = Event { id: "a".into(), live: true, close: true, detail: Some("4th, 2:41".into()), leaders: vec![["Points".into(), "A".into(), "B".into()]], sides: vec![side("108"), side("110")], ..Default::default() };
        e.conceal(true);
        assert!(e.score().is_none() && e.detail.is_none() && !e.close && e.leaders.is_empty() && e.sides.iter().all(|x| x.lines.is_empty()));
        e.conceal(true);
        e.conceal(false);
        assert_eq!((e.score().as_deref(), e.detail.as_deref(), e.close, e.leaders.len(), e.sides[1].lines.len()), (Some("108–110"), Some("4th, 2:41"), true, 1, 1));
        // One to come has nothing to hide.
        let mut later = Event::default();
        later.conceal(true);
        assert!(later.secret.is_none());
    }

    /// Left and Right in the guide go from programme to programme, not back to one that's over.
    #[test]
    fn a_remote_goes_along_a_channels_programmes() {
        let list: Vec<Prog> = (0..4).map(|n| (n * 30 * MIN, (n + 1) * 30 * MIN, format!("Programme {n}"))).collect();
        let step = |from: &str, right: bool| guide_beside(&list, "p|1-a", from, 40 * MIN, right).map(|x| x.0);
        let later = |n: i64| format!("later-p|1-a-{}", n * 30 * MIN);
        assert_eq!(step("now-p|1-a", true), Some(later(2)));
        assert_eq!(step(&later(2), true), Some(later(3)));
        assert_eq!(step(&later(3), true), None);
        assert_eq!(step(&later(2), false).as_deref(), Some("now-p|1-a"));
        assert_eq!(step("now-p|1-a", false), None);
    }

    /// On now's answer: the games as the Sport page has them, and the channels as they come.
    #[test]
    fn on_now_reads_its_small_answer() {
        let feed: NowFeed = serde_json::from_value(serde_json::json!({
            "listings": [{ "id": "g", "title": "A v B", "sport": "nba", "on": true, "start": 1, "ways": [{ "title": "ESPN", "copies": ["p|1"], "when": "live" }] }],
            "sports": [{ "key": "nba", "label": "NBA" }], "chosen": { "sports": ["nba"], "teams": [], "regions": [] },
            "cards": [{ "key": "AU:sbs", "name": "SBS", "keys": ["p|2"], "on": [[0, 9, "News"]] }], "saved": true,
        })).unwrap();
        let (sport, cards, saved) = feed.split(5);
        assert_eq!((sport.events.len(), sport.events[0].best().map(|w| w.keys.len()), cards[0].on.len(), saved), (1, Some(1), 1, true));
    }

    /// A country's whole list opened at once builds the rows near the screen, however many channels it has.
    #[test]
    fn a_long_channel_list_builds_only_what_is_near_the_screen() {
        let nodes = |n: usize| {
            let rt = runtime(View::Channels, (1440.0, 900.0), |g| { g.browse = browse(n); g.more.insert("all-Entertainment".into()); });
            rt.instances.len()
        };
        let (few, many) = (nodes(200), nodes(4000));
        assert!(few > 50, "the channels are drawn: {few}");
        assert!(many < few * 2, "4,000 channels draw {many} shapes, 200 draw {few}");
    }

    /// A game pressed in the week opens under its line, pressed again or with Escape it closes, and the rest of the
    /// week stays.
    #[test]
    fn a_game_opens_inside_the_week() {
        let mut rt = runtime(View::Sport, (1440.0, 900.0), |g| {
            let day = |n: i64| g.now + n * DAY;
            let game = |id: &str, n: i64| Event { id: id.into(), sport: "nba".into(), title: format!("Game {id}"), start: day(n), days: 1, ..Default::default() };
            g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), ..Default::default() }], events: vec![game("a", 1), game("b", 1), game("c", 1), game("d", 2)], ..Default::default() };
            g.sport_at = f64::MAX;
        });
        fn at(rt: &rune::Runtime<State>, key: &str) -> Option<[f32; 4]> { rt.presented(key).map(|r| r.0) }
        fn press(rt: &mut rune::Runtime<State>, id: &str) -> bool {
            let r = at(rt, &format!("cell-{id}")).unwrap_or_else(|| panic!("no cell {id}"));
            rt.pointer_move(r[0] + 20.0, r[1] + 20.0);
            rt.pointer_down(r[0] + 20.0, r[1] + 20.0);
            rt.pointer_up(r[0] + 20.0, r[1] + 20.0);
            for _ in 0..90 { rt.frame(1.0 / 60.0); }
            at(rt, "week-panel").is_some()
        }
        let below = at(&rt, "cell-c").unwrap()[1];
        assert!(press(&mut rt, "a"));
        let (cell, panel, third) = (at(&rt, "cell-a").unwrap(), at(&rt, "week-panel").unwrap(), at(&rt, "cell-c").unwrap());
        assert!((cell[1] + cell[3] - panel[1]).abs() < 1.0, "the panel hangs from its cell: {cell:?} {panel:?}");
        assert!(third[1] > below + 150.0 && third[1] >= panel[1] + panel[3] - 1.0, "the next line moved down: {third:?}");
        assert!(press(&mut rt, "d") && rt.state.live.chosen.as_deref() == Some("d"));
        assert!(!press(&mut rt, "d"));
        assert!(press(&mut rt, "b"));
        let closed = std::rc::Rc::new(std::cell::Cell::new((false, true)));
        let seen = closed.clone();
        rt.update(move |s, tx| seen.set((s.close_week_game(tx), s.close_week_game(tx))));
        assert_eq!(closed.get(), (true, false));
        // One low in the week brings its whole panel into view.
        rt.state.live.sport.events = (0..11).map(|n| Event { id: format!("g{n}"), sport: "nba".into(), title: format!("Game {n}"), start: rt.state.live.now + DAY, days: 1, ..Default::default() }).collect();
        rt.set_viewport((1240.0, 560.0), 1.0);
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(press(&mut rt, "g3"));
        let panel = at(&rt, "week-panel").unwrap();
        assert!(panel[1] > 0.0 && panel[1] + panel[3] <= 561.0, "in view: {panel:?}");
    }

    /// A black logo is redrawn in white, one with white inside gets a pale plate, and the rest stay as they are.
    #[test]
    fn dark_logos_show_on_dark_pages() {
        let of = |parts: &[([u8; 4], usize)]| dark_logo(&parts.iter().flat_map(|(p, n)| p.repeat(*n)).collect::<Vec<u8>>());
        let (black, white, red, clear) = ([0, 0, 0, 255], [255, 255, 255, 255], [220, 20, 30, 255], [0, 0, 0, 0]);
        assert_eq!(of(&[(black, 500), (clear, 500)]), Some(true));
        assert_eq!(of(&[(black, 300), (red, 200), (clear, 500)]), Some(true));
        assert_eq!(of(&[(black, 400), (white, 100), (clear, 500)]), Some(false));
        assert_eq!(of(&[(red, 500), (clear, 500)]), None);
        assert_eq!(of(&[(black, 900), (white, 100)]), None, "it has its own background");
    }

    /// The black turns white with its edges, navy a blue that shows, and a colour stays.
    #[test]
    fn a_dark_logo_is_lightened() {
        let of = |p: [u8; 4]| { let mut p = p.to_vec(); lighten(&mut p); [p[0], p[1], p[2], p[3]] };
        assert_eq!(of([0, 0, 0, 255]), [255, 255, 255, 255]);
        assert_eq!(of([60, 60, 60, 90]), [195, 195, 195, 90], "its see-through edge");
        assert_eq!(of([220, 20, 30, 255]), [220, 20, 30, 255]);
        let navy = of([0, 32, 78, 255]);
        assert!(navy[2] > 240 && navy[1] > 120 && navy[0] < navy[1], "{navy:?}");
    }

    /// Read from the file as it comes: a picture's pixels are gone once it is on the graphics card, and black logos stayed black.
    #[test]
    fn a_logo_is_read_as_it_comes() {
        let png = |ink: [u8; 4]| {
            let mut img = ::image::RgbaImage::from_pixel(40, 20, ::image::Rgba([0, 0, 0, 0]));
            for x in 5..25 { for y in 5..15 { img.put_pixel(x, y, ::image::Rgba(ink)); } }
            let mut out = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut out), ::image::ImageFormat::Png).unwrap();
            out
        };
        let club = net::url("/img/espn/club.png#96");
        read_logo("https://logos.example/black.png#96", 96, &png([0, 0, 0, 255]));
        read_logo("https://logos.example/red.png#96", 96, &png([220, 20, 30, 255]));
        read_logo(&club, 96, &png([0, 0, 0, 255]));
        read_logo("https://logos.example/broken.png#96", 96, b"not a picture");
        for _ in 0..2 { assert!(matches!(logo_look("https://logos.example/black.png#96"), LogoLook::White(_)), "and it's remembered"); }
        for plain in ["https://logos.example/red.png#96", club.as_str(), "https://logos.example/broken.png#96"] { assert!(matches!(logo_look(plain), LogoLook::Plain), "{plain}"); }
    }

    /// The open game's card: its numbers and the whole table beside the score, and every stream under them.
    #[test]
    fn a_games_card_has_its_streams_under_its_numbers() {
        for (width, over) in [(1440.0, false), (1440.0, true), (1120.0, false)] {
            let mut rt = runtime(View::Sport, (width, 1100.0), |g| {
                let club = |n: i64| Club { id: format!("nba:{n}"), short: format!("Team {n}"), ..Default::default() };
                let ways = if over { vec![] } else { (0..12).map(|n| Way { title: format!("Channel {n}"), keys: vec![format!("k{n}")], count: 1, ..Default::default() }).collect() };
                g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), teams: true, ..Default::default() }], ..Default::default() };
                g.sport.events = vec![Event { id: "a".into(), sport: "nba".into(), title: "One at Two".into(), start: g.now + if over { -MIN } else { DAY }, done: over, days: 1, sides: vec![club(1), club(2)], ways, ..Default::default() }];
                g.sport_at = f64::MAX;
                g.chosen = Some("a".into());
                g.tables.insert("nba".into(), (f64::MAX, Some(vec![Table { name: "Eastern Conference".into(), columns: vec!["W".into()], teams: (1..16).map(|n| (club(n), vec!["9".into()])).collect(), ..Default::default() }])));
                let form = || (0..5).map(|_| PastGame { result: "W".into(), score: "108-100".into(), opponent: "BOS".into(), ..Default::default() }).collect();
                let out = || vec![["A. Player".into(), "Out".into()], ["B. Player".into(), "Day-To-Day".into()]];
                let side = |n: i64| if !over { GameSide { id: format!("nba:{n}"), form: form(), out: out(), ..Default::default() } } else { GameSide { id: format!("nba:{n}"), players: vec![BoxPart { columns: vec!["PTS".into(), "REB".into()], rows: (0..10).map(|p| (format!("Player {p}"), vec!["20".into(), "5".into()])).collect(), ..Default::default() }], ..Default::default() } };
                g.details.insert("a".into(), (f64::MAX, Some(GameDetail { sides: vec![side(1), side(2)], ..Default::default() })));
            });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            // Slim until asked, and then for good.
            let slim = rt.presented("week-panel").unwrap().0;
            assert_eq!(rt.presented("outlook").is_some(), !over, "one to come says how its sides are going");
            assert!(slim[3] < 345.0 && rt.presented("game-standings").is_none(), "{slim:?}");
            // Two lines of them, and a way to the rest. A TV has no sidebar, so there they may all fit.
            let (more, last) = (rt.presented("ways-more").is_some(), rt.presented("way-11").is_some());
            assert_eq!(rt.presented("way-2").is_some(), !over);
            assert!(if over { !more && !last } else if crate::ui::on_tv() { more != last } else { more && !last }, "{more} {last}");
            assert!(rt.presented("week-panel-more").is_some());
            // Not by a press: that writes this computer's settings.
            rt.update(|s, _| s.prefs.game_detail = true);
            for _ in 0..90 { rt.frame(1.0 / 60.0); }
            let at = |key: &str| rt.presented(key).map(|r| r.0);
            let (panel, table) = (at("week-panel").unwrap(), at("game-standings").expect("the table"));
            assert!(table[3] > if crate::ui::on_tv() { 310.0 } else { 330.0 }, "every team is there: {table:?}"); // lower rows on a TV
            assert_eq!(at("way-0").is_some(), !over);
            if let Some(way) = at("way-0") {
                // Under everything, or in a narrow window under the score, beside the table.
                let beside = way[1] < table[1] + table[3] - 1.0;
                assert!(!beside || width < 1200.0 && way[0] + way[2] <= table[0] && way[1] > table[1] + 100.0, "{way:?} under or beside {table:?}");
                if beside { assert!(at("ways-more").is_some(), "the short list there says there are more"); continue; }
                let last = at("way-11").expect("every stream shows");
                assert!(last[1] + last[3] <= panel[1] + panel[3], "the card grew to hold {last:?}");
            }
        }
    }

    /// A window's tabs are beside the title, clear of search however small it is, and come into its place as the page
    /// scrolls; the days and the sport stay over the games, and what has nothing on is last.
    #[test]
    fn a_weeks_days_stay_as_it_scrolls() {
        if !crate::ui::on_computer() { return; }
        for (w, titled) in [(1440.0, true), (1100.0, true), (900.0, false), (700.0, false)] {
            let mut rt = runtime(View::Sport, (w, 420.0), |g| {
                let info = |key: &str| SportInfo { key: key.into(), label: key.into(), teams: true, ..Default::default() };
                let game = |n: i64| Event { id: format!("g{n}"), sport: "nba".into(), title: format!("Game {n}"), start: g.now + DAY + n, days: 1, ..Default::default() };
                g.sport = SportFeed { loaded: true, followed: vec!["f1".into(), "nba".into()], sports: vec![info("f1"), info("nba")], events: (0..12).map(game).collect(), ..Default::default() };
                g.sport_at = f64::MAX;
            });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            let at = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).map(|r| r.0);
            assert_eq!(rt.state.live.sports_shown().iter().map(|x| (x.0.key.as_str(), x.1)).collect::<Vec<_>>(), [("nba", true), ("f1", false)]);
            let (first, last, search) = (at(&rt, "live-tab-0").unwrap(), at(&rt, "live-tab-2").unwrap(), at(&rt, "search").expect("search"));
            assert!(last[0] + last[2] <= search[0] && first[1] < 86.0, "{w}: {last:?} {search:?}");
            assert_eq!(first[0] - crate::ui::page_start() > 100.0, titled, "{w}: {first:?}");
            if w < 960.0 { continue; } // a phone's days, in a small window
            // However little it scrolls, they go the whole way.
            rt.wheel(w - 200.0, 300.0, -40.0);
            for _ in 0..90 { rt.frame(1.0 / 60.0); }
            assert!((first[0] - at(&rt, "live-tab-0").unwrap()[0] - crate::ui::LIVE_TABS_SLIDE).abs() < 1.0);
            rt.wheel(w - 200.0, 300.0, -1000.0);
            for _ in 0..90 { rt.frame(1.0 / 60.0); }
            let (moved, days) = (at(&rt, "live-tab-0").unwrap(), at(&rt, "day-heads").unwrap());
            assert!((first[0] - moved[0] - crate::ui::LIVE_TABS_SLIDE).abs() < 1.0, "{w}: {first:?} to {moved:?}");
            assert_eq!(rt.state.desktop_header_title_opacity.get(), 0.0);
            assert!((days[1] - 86.0).abs() < 1.0, "{w}: {days:?}");
            assert!(at(&rt, "cell-g0").is_none_or(|c| c[1] < days[1] + days[3]), "the games went under them");
            rt.update(|s, tx| { s.live.only = Some("f1".into()); tx.instant(); });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert!(at(&rt, "day-heads").is_none(), "nothing on: no empty week");
        }
    }

    /// `JASKTV_PHONE=1 cargo test a_phones_tabs_are_in_its_header -- --ignored`: in place of the wordmark, clear of the
    /// buttons on a narrow phone too, there however far down the page is, and the month is a press from the days.
    #[test]
    #[ignore = "a run of its own, with JASKTV_PHONE=1"]
    fn a_phones_tabs_are_in_its_header() {
        for w in [360.0, 384.0, 412.0] {
            let mut rt = runtime(View::Sport, (w, 832.0), |g| {
                let game = |n: i64| Event { id: format!("g{n}"), sport: "nba".into(), title: format!("Game {n}"), start: g.now + (n / 3 + 1) * DAY, days: 1, ways: vec![Way { title: "NBA".into(), keys: vec![format!("k{n}")], count: 1, ..Default::default() }], ..Default::default() };
                g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), ..Default::default() }], events: (0..18).map(game).collect(), ..Default::default() };
                g.sport_at = f64::MAX;
            });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            let at = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).map(|r| r.0);
            let (first, last) = (at(&rt, "live-tab-0").unwrap(), at(&rt, "live-tab-2").unwrap());
            // Three buttons in the app; Devices needs its core, so not here.
            let buttons = w - 16.0 - 3.0 * 44.0 - 2.0 * 8.0;
            assert!(first[0] >= 7.0 && last[0] + last[2] <= buttons && last[3] >= 44.0, "{w}: {first:?} {last:?} before {buttons}");
            let calendar = at(&rt, "sport-span-Month").expect("the way to the month");
            assert!(calendar[0] + calendar[2] <= w, "{calendar:?}");
            rt.wheel(200.0, 600.0, -900.0);
            for _ in 0..60 { rt.frame(1.0 / 60.0); }
            assert_eq!(at(&rt, "live-tab-0"), Some(first));
            rt.update(|s, tx| { s.live.span = Span::Month; tx.instant(); });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            // Week, Month and Season are on one line, whichever shows.
            let back = at(&rt, "sport-span-Week").expect("the way back");
            assert!(back[0] + back[2] <= w && at(&rt, "month-on").is_some_and(|r| r[0] + r[2] <= w) && at(&rt, "sport-span-Season").is_some_and(|r| r[0] > back[0] && r[0] + r[2] <= w));
            // Inside a game the wordmark is back.
            rt.update(|s, tx| s.live_view(View::Game("g0".into()), tx));
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert!(at(&rt, "live-tab-0").is_none());
        }
    }

    /// A wide window's week starts with what's on now, when something is.
    #[test]
    fn a_wide_week_says_whats_on_now() {
        for live in [true, false] {
            let mut rt = runtime(View::Sport, (1440.0, 900.0), |g| {
                let club = |n: i64| Club { id: format!("nba:{n}"), short: format!("Team {n}"), ..Default::default() };
                g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), teams: true, ..Default::default() }], ..Default::default() };
                g.sport.events = vec![Event { id: "a".into(), sport: "nba".into(), title: "One at Two".into(), start: g.now, live, days: 1, sides: vec![club(1), club(2)],
                    ways: vec![Way { title: "Channel".into(), keys: vec!["p|1".into()], count: 1, ..Default::default() }], ..Default::default() }];
                g.sport_at = f64::MAX;
            });
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert_eq!((rt.presented("now-strip").is_some(), rt.presented("now-play-a").is_some()), (live, live));
        }
    }

    /// The month lays out all its days, a day pressed opens under its week, and a game of a later month has its page.
    #[test]
    fn a_month_opens_its_days() {
        for size in [(1440.0, 1000.0), (412.0, 892.0)] {
            let mut rt = runtime(View::Sport, size, |g| {
                g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), ..Default::default() }], ..Default::default() };
                g.sport_at = f64::MAX;
                g.span = Span::Month;
                g.month = 1;
                let first = month_first(day_of(g.now), 1);
                let game = |n: i64| Event { id: format!("m{n}"), sport: "nba".into(), title: format!("Game {n}"), start: g.now + (first + n - day_of(g.now)) * DAY, days: 1, ..Default::default() };
                g.months.insert(first, (f64::MAX, Some((0..28).map(game).collect())));
            });
            let first = month_first(day_of(rt.state.live.now), 1);
            let r = rt.presented(&format!("month-{}", first + 8)).expect("a day").0;
            assert!(rt.presented("game-m8").is_none());
            rt.pointer_move(r[0] + 12.0, r[1] + 12.0);
            rt.pointer_down(r[0] + 12.0, r[1] + 12.0);
            rt.pointer_up(r[0] + 12.0, r[1] + 12.0);
            for _ in 0..60 { rt.frame(1.0 / 60.0); }
            let tile = rt.presented("game-m8").expect("its game").0;
            assert!(tile[1] > r[1] + r[3] - 1.0 && rt.presented("game-m9").is_none(), "{tile:?} under {r:?}");
            assert!(rt.state.live.event("m20").is_some());
        }
        assert_eq!((month_name(month_first(20_818, 0)).1, month_name(month_first(20_818, 2)).1), ("2026-12".into(), "2027-02".into()));
        assert_eq!([-1, -12].map(|n| month_name(month_first(20_818, n)).1), ["2026-11", "2025-12"]);
    }

    /// A season of races has every round and its winner, and a league's its playoffs; a round goes to its week. Winners wait
    /// to be asked for while scores are hidden.
    /// A circuit comes as a path: the drawing library takes it, and refuses one with anything else in it.
    #[test]
    fn a_circuit_sent_as_a_path_can_be_drawn() {
        let read = |d: &str| serde_json::from_value::<SeasonFeed>(serde_json::json!({"label": "2027", "rounds": [{"title": "Bahrain", "outline": d}]})).unwrap().read().rounds.remove(0);
        let good = read("M10.0 20.5L190.0 30.0L100.0 180.0Z");
        assert!(good.pictured() && good.shape.is_some());
        assert!(read(r#"M0 0"/><script>x</script><path d=""#).shape.is_none());
    }

    /// A sport with nothing on this week: a phone shows what's next in its season, and goes there.
    #[test]
    fn a_quiet_week_leads_to_its_season() {
        let mut rt = runtime(View::Sport, (412.0, 892.0), |g| {
            g.sport = SportFeed { loaded: true, followed: vec!["f1".into()], sports: vec![SportInfo { key: "f1".into(), label: "F1".into(), season: true, meeting: true, ..Default::default() }], later: vec![Later { sport: "f1".into(), ..Default::default() }], ..Default::default() };
            (g.sport_at, g.only) = (f64::MAX, Some("f1".into()));
            let round = |n: i64| Round { title: format!("Round {n}"), start: g.now + n * 30 * DAY, end: g.now + n * 30 * DAY, over: n < 1, ..Default::default() };
            for back in [0, 1] { g.seasons.insert(("f1".into(), back), (f64::MAX, Some(Season { label: "2027".into(), rounds: (0..4).map(round).collect(), ..Default::default() }))); }
        });
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("season-next").is_some() && rt.presented("sport-span-Season").is_some());
        let r = rt.presented("see-season").expect("the way to its season").0;
        rt.pointer_move(r[0] + 9.0, r[1] + 9.0);
        rt.pointer_down(r[0] + 9.0, r[1] + 9.0);
        rt.pointer_up(r[0] + 9.0, r[1] + 9.0);
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.live.span == Span::Season && rt.presented("round-1").is_some());
        // A race a month off opens on a page of its own, with its sessions, and Back is the season again.
        let start = rt.state.live.now + 30 * DAY;
        rt.state.live.round_details.insert(("f1".into(), 0, 1), (f64::MAX, Some(RoundDetail { sessions: vec![RoundSession { name: "Qualifying".into(), start }, RoundSession { name: "Race".into(), start: start + DAY }], ..Default::default() })));
        let r = rt.presented("round-1").unwrap().0;
        rt.pointer_move(r[0] + 9.0, r[1] + 9.0);
        rt.pointer_down(r[0] + 9.0, r[1] + 9.0);
        rt.pointer_up(r[0] + 9.0, r[1] + 9.0);
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("round-hero").is_some() && rt.presented("session-at-1").is_some() && rt.presented("round-2").is_none());
        rt.update(|s, tx| { assert!(s.live_back(tx)); });
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("round-hero").is_none() && rt.presented("round-1").is_some());
    }

    /// A championship: its table, the first ten until the rest are asked for, and how it went; the pointer over a round
    /// has that round's points.
    #[test]
    fn a_championship_shows_how_it_went() {
        // High enough for its rounds to be in two months, as they are on some days.
        let mut rt = runtime(View::Sport, (1440.0, 1300.0), |g| {
            let info = SportInfo { key: "f1".into(), label: "F1".into(), season: true, meeting: true, ..Default::default() };
            g.sport = SportFeed { loaded: true, followed: vec!["f1".into()], sports: vec![info], ..Default::default() };
            (g.sport_at, g.span, g.only) = (f64::MAX, Span::Season, Some("f1".into()));
            let who = |n: usize| format!("Driver {n}");
            let feed = serde_json::json!({"label": "2026", "champions": [{"name": who(0)}], "facts": [{"what": "Most wins", "who": who(0), "note": "9"}],
                "rounds": (0..3i64).map(|n| serde_json::json!({"title": format!("Round {n}"), "start": g.now - (30 - n) * DAY, "end": g.now - (30 - n) * DAY, "over": true, "winner": "A Driver", "podium": ["A Driver", "B Other"]})).collect::<Vec<_>>(),
                "tables": [{"name": "Drivers", "columns": ["Wins", "PTS"], "rows": (0..14).map(|n| serde_json::json!([{"names": [who(n)]}, ["1", (40 - n).to_string()]])).collect::<Vec<_>>(), "about": [{"note": "A Team"}]}],
                "runs": [{"rounds": ["AUS", "CHN", "JPN"], "lines": (0..9).map(|n| serde_json::json!({"name": who(n), "short": "DRV", "points": [1.0, 2.0, 40.0 - n as f64]})).collect::<Vec<_>>()}]});
            let feed = |back: i64| (back, serde_json::from_value::<SeasonFeed>(feed.clone()).unwrap().read());
            for (back, x) in [feed(0), feed(1)] { g.seasons.insert(("f1".into(), back), (f64::MAX, Some(x))); }
        });
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        // The season after it hasn't begun, and shows nothing of this one.
        let ahead = Season { label: "2027".into(), rounds: vec![Round { title: "Round 0".into(), start: rt.state.live.now + 60 * DAY, end: rt.state.live.now + 60 * DAY, ..Default::default() }], ..Default::default() };
        let this = rt.state.live.seasons.insert(("f1".into(), 0), (f64::MAX, Some(ahead)));
        rt.update(|_, tx| tx.instant());
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented("round-0").is_some() && ["season-champion", "season-run", "season-table-0"].iter().all(|k| rt.presented(k).is_none()));
        rt.state.live.seasons.insert(("f1".into(), 0), this.unwrap());
        rt.update(|_, tx| tx.instant());
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        let chart = rt.presented("season-run").expect("its chart").0;
        assert!(rt.presented("season-track").is_some());
        // A remote on it goes along the rounds, from the last.
        if crate::ui::on_tv() {
            rt.hooks.on_key_capture = Some(crate::on_key);
            rt.hooks.on_key_up_capture = Some(crate::on_key_up);
            rt.update(|_, tx| tx.focus_when_shown("season-run", true));
            for _ in 0..10 { rt.frame(1.0 / 60.0); }
            let mut seen = vec![rt.state.live.run_at];
            for key in [rune::Key::Left, rune::Key::Left, rune::Key::Left, rune::Key::Right] {
                rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
                rt.key_up(rune::KeyEvent { key, mods: Default::default() });
                std::thread::sleep(Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
                for _ in 0..10 { rt.frame(1.0 / 60.0); }
                seen.push(rt.state.live.run_at);
            }
            assert_eq!(seen, [Some(2), Some(1), Some(0), Some(0), Some(1)]);
            assert_eq!(rt.core().focused_key().as_deref(), Some("season-run"));
            rt.update(|_, tx| tx.blur());
            for _ in 0..5 { rt.frame(1.0 / 60.0); }
            assert_eq!(rt.state.live.run_at, None);
            return;
        }
        // A finger taps the round, and again to put it away.
        if crate::ui::phone_layout() {
            let (x, y) = (chart[0] + 38.0 + (chart[2] - 130.0) * 2.0 / 3.0, chart[1] + 60.0);
            for want in [Some(1), None] {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                for _ in 0..5 { rt.frame(1.0 / 60.0); }
                assert_eq!(rt.state.live.run_at, want);
            }
            return;
        }
        // The rounds are a third of the way each, between the points' names and the drivers'.
        rt.pointer_move(chart[0] + 38.0 + (chart[2] - 130.0) * 2.0 / 3.0, chart[1] + 60.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.live.run_at, Some(1));
        rt.pointer_move(chart[0] - 20.0, chart[1] - 5.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.live.run_at, None);
        let all = rt.presented("season-table").expect("the rest of the table").0;
        rt.pointer_move(all[0] + 5.0, all[1] + 5.0);
        rt.pointer_down(all[0] + 5.0, all[1] + 5.0);
        rt.pointer_up(all[0] + 5.0, all[1] + 5.0);
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.live.more.contains("season-table"));
    }

    #[test]
    fn a_season_has_its_rounds_and_playoffs() {
        for size in [(1440.0, 1000.0), (412.0, 892.0)] {
            let mut rt = runtime(View::Sport, size, |g| {
                let sport = |key: &str, meeting: bool| SportInfo { key: key.into(), label: key.to_uppercase(), season: true, meeting, ..Default::default() };
                g.sport = SportFeed { loaded: true, followed: vec!["f1".into(), "nba".into()], sports: vec![sport("f1", true), sport("nba", false)], ..Default::default() };
                g.sport_at = f64::MAX;
                g.span = Span::Season;
                let round = |n: i64| Round { title: format!("Round {n}"), start: g.now + (n - 10) * 7 * DAY, end: g.now + (n - 10) * 7 * DAY, over: n < 10, winner: (n < 10).then(|| "A Driver".into()), ..Default::default() };
                let side = |n: i64| Club { id: format!("nba:{n}"), short: format!("Team {n}"), score: Some(n.to_string()), ..Default::default() };
                let series = |a: i64, b: i64| Some(Series { round: "A round".into(), sides: vec![side(a), side(b)], won: Some(0), end: g.now - 30 * DAY });
                let f1 = Season { label: "2026".into(), rounds: (0..20).map(round).collect(), ..Default::default() };
                let nba = Season { label: "2025–26".into(), parts: vec![Part { name: "Playoffs".into(), start: g.now - 60 * DAY, end: g.now - 20 * DAY }], bracket: vec![vec![series(1, 2), None], vec![series(1, 3)]], champions: vec![Champion { name: "Team 1".into(), ..Default::default() }], ..Default::default() };
                for back in [0, 1] { g.seasons.insert(("f1".into(), back), (f64::MAX, Some(f1.clone()))); g.seasons.insert(("nba".into(), back), (f64::MAX, Some(nba.clone()))); }
            });
            let show = |rt: &mut rune::Runtime<State>, only: Option<&str>| { rt.update(|s, tx| { s.live.only = only.map(str::to_string); s.live.span = Span::Season; tx.instant(); }); for _ in 0..5 { rt.frame(1.0 / 60.0); } };
            show(&mut rt, None);
            assert_eq!(["lane-f1", "lane-nba", "soon-f1"].map(|k| rt.presented(k).is_some()), [size.0 > 1000.0, size.0 > 1000.0, true]);
            show(&mut rt, Some("nba"));
            assert!(rt.presented(if size.0 > 1000.0 { "series-1-0" } else { "series-0" }).is_some());
            show(&mut rt, Some("f1"));
            // Its months are over it.
            assert_eq!(rt.presented("season-track").is_some(), size.0 > 1000.0);
            // A phone opens with the next one, across it.
            let press = |rt: &mut rune::Runtime<State>, key: &str| {
                let r = rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0;
                rt.pointer_move(r[0] + 12.0, r[1] + 12.0);
                rt.pointer_down(r[0] + 12.0, r[1] + 12.0);
                rt.pointer_up(r[0] + 12.0, r[1] + 12.0);
                for _ in 0..10 { rt.frame(1.0 / 60.0); }
            };
            press(&mut rt, if size.0 > 1000.0 { "round-1" } else { "season-next" });
            assert!(rt.presented("round-hero").is_some() && rt.state.live.span == Span::Season);
            // One that's over has its week, for whatever there is to watch of it.
            if size.0 > 1000.0 {
                press(&mut rt, "round-week");
                assert!(rt.presented("round-hero").is_none() && rt.state.live.span == Span::Week && rt.state.live.week == -9);
            }
        }
    }

    /// The week before is what happened in it, out of its month's schedule; Week is this one again.
    #[test]
    fn a_week_back_has_its_results() {
        let mut rt = runtime(View::Sport, (1440.0, 900.0), |g| {
            let club = |n: i64, score: &str| Club { id: format!("nba:{n}"), short: format!("Team {n}"), score: Some(score.into()), ..Default::default() };
            let game = |id: &str, start: i64, done: bool| Event { id: id.into(), sport: "nba".into(), title: "One at Two".into(), start, done, days: 1, sides: vec![club(1, "128"), club(2, "121")], ..Default::default() };
            g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), ..Default::default() }], events: vec![game("next", g.now + DAY, false)], ..Default::default() };
            g.sport_at = f64::MAX;
            let today = day_of(g.now);
            for d in [today - 7, today - 1] { g.months.insert(month_first(d, 0), (f64::MAX, Some(vec![game("was", g.now - 3 * DAY, true)]))); }
        });
        let shown = |rt: &rune::Runtime<State>| ["cell-was", "cell-next"].map(|k| rt.presented(k).is_some());
        let press = |rt: &mut rune::Runtime<State>, key: &str| {
            let r = rt.presented(key).expect("a button").0;
            let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..10 { rt.frame(1.0 / 60.0); }
        };
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        assert_eq!(shown(&rt), [false, true]);
        press(&mut rt, "week-back");
        assert_eq!((rt.state.live.week, shown(&rt)), (-1, [true, false]));
        press(&mut rt, "sport-span-Week");
        assert_eq!((rt.state.live.week, shown(&rt)), (0, [false, true]));
    }

    /// A TV's week, up and down it by the remote: Rune checks each picture it carries over against a fresh one.
    #[test]
    fn a_tvs_week_is_drawn_right_as_it_scrolls() {
        if !crate::ui::on_tv() { return; }
        for (w, h) in [(960.0, 540.0), (1920.0, 1080.0)] {
            let mut rt = runtime(View::Sport, (w, h), |g| {
                let game = |d: i64, i: i64| Event { id: format!("{d}-{i}"), ways: vec![Way { title: "NBA".into(), keys: vec![format!("k-{d}-{i}")], count: 1, ..Default::default() }], sport: "nba".into(),
                    title: format!("Game {d}-{i}"), start: g.now + d * DAY, days: 1, ..Default::default() };
                g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), ..Default::default() }],
                    events: (0..7).flat_map(|d| (0..4).map(move |i| (d, i))).map(|(d, i)| game(d, i)).collect(), ..Default::default() };
                g.sport_at = f64::MAX;
            });
            for (key, times) in [(rune::Key::Down, 14), (rune::Key::Up, 14), (rune::Key::Down, 5)] {
                for _ in 0..times { rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() }); for _ in 0..12 { rt.frame(1.0 / 60.0); } }
            }
        }
    }

    /// A phone's week is one page: the day strip marks the day scrolled to, a day pressed comes up under it, and games
    /// nothing shows wait to be asked for.
    #[test]
    fn a_phones_week_is_one_timeline() {
        if crate::ui::on_tv() { return; }
        let mut rt = runtime(View::Sport, (412.0, 892.0), |g| {
            let way = |id: &str| Way { title: "NBA".into(), keys: vec![format!("k-{id}")], count: 1, ..Default::default() };
            let game = |id: String, n: i64, have: bool| Event { ways: if have { vec![way(&id)] } else { vec![] }, sport: "nba".into(), title: format!("Game {id}"), start: g.now + n * DAY, days: 1, id, ..Default::default() };
            let mut events: Vec<Event> = (1..7).flat_map(|d| (0..4).map(move |i| (d, i))).map(|(d, i)| game(format!("{d}-{i}"), d, i < 3)).collect();
            events.push(Event { live: true, start: g.now - MIN, ..game("on".into(), 0, true) });
            g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), ..Default::default() }], events, ..Default::default() };
            g.sport_at = f64::MAX;
        });
        let at = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).map(|r| r.0);
        let mut time = 0.0;
        let mut tap = |rt: &mut rune::Runtime<State>, x: f32, y: f32| {
            time += 1.0;
            rt.touch(1, rune::TouchPhase::Started, x, y, time);
            for _ in 0..4 { rt.frame(1.0 / 60.0); }
            rt.touch(1, rune::TouchPhase::Ended, x, y, time + 0.07);
            rt.frame(1.0 / 60.0);
        };
        let today = day_of(rt.state.live.now);
        assert!(at(&rt, "now-on").is_some() && at(&rt, "game-1-0").is_some());
        assert!(at(&rt, "game-1-3").is_none(), "nothing shows it");
        let strip = at(&rt, &format!("strip-{today}")).unwrap();
        rt.state.clock = 10.0;
        rt.wheel(200.0, 700.0, -1000.0);
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.live.day.is_some_and(|d| d > today), "the strip follows: {:?}", rt.state.live.day);
        let day = today + 3;
        let held = at(&rt, &format!("strip-{day}")).unwrap();
        assert!(held[1] < strip[1] && held[1] > 40.0, "the strip stays in view: {held:?}");
        tap(&mut rt, held[0] + 20.0, held[1] + 20.0);
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        // Pressed over a game that has gone behind it, it's still the strip that's pressed.
        for n in 0..12 {
            rt.wheel(200.0, 700.0, if n < 6 { 37.0 } else { -53.0 });
            for _ in 0..40 { rt.frame(1.0 / 60.0); }
            let held = at(&rt, &format!("strip-{}", today + 5)).unwrap();
            tap(&mut rt, held[0] + 20.0, held[1] + 20.0);
            rt.frame(1.0 / 60.0);
            assert!(rt.state.live.view == View::Sport && rt.state.live.day == Some(today + 5), "try {n}: {:?}", rt.state.live.day);
            let back = at(&rt, &format!("strip-{day}")).unwrap();
            tap(&mut rt, back[0] + 20.0, back[1] + 20.0);
            for _ in 0..30 { rt.frame(1.0 / 60.0); }
        }
        // Back from a game, the page is where it was.
        let before = at(&rt, &format!("day-{day}")).unwrap();
        rt.update(move |s, tx| s.live_view(View::Game(format!("{}-0", 3)), tx));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt.update(|s, tx| { s.live_back(tx); });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!((at(&rt, &format!("day-{day}")).unwrap()[1] - before[1]).abs() < 1.0);
        let under = at(&rt, &format!("day-{day}")).unwrap();
        assert_eq!(rt.state.live.day, Some(day));
        assert!((under[1] - held[1] - held[3]).abs() < 16.0, "it comes up under the strip: {under:?} {held:?}");
    }

    /// What core said, in place of asking it.
    fn answered(g: &mut Guide) {
        let dir = std::path::PathBuf::from(std::env::var("JASKTV_ANSWERS").expect("JASKTV_ANSWERS"));
        let read = |n: &str| std::fs::read(dir.join(format!("{n}.json"))).unwrap();
        g.sport = serde_json::from_slice::<OnTv>(&read("on")).unwrap().feed(g.now);
        g.tv = serde_json::from_slice(&read("tv")).unwrap();
        g.tv.loaded = true;
        g.browse = serde_json::from_slice(&read("gb")).unwrap();
        g.browse.sort();
        g.browse.loaded = true;
        g.detail = serde_json::from_slice(&read("bbc")).ok();
        g.order = Some(g.browse.mine.clone());
        // Nothing is fetched over them.
        (g.sport_at, g.tv_at, g.browse_at) = (f64::MAX, f64::MAX, f64::MAX);
    }

    /// `JASKTV_TV=1 cargo test a_tv_chooses_a_games_stream -- --ignored`: a remote gets to a game's list of streams, down
    /// it, and with Back to the button it came from.
    #[test]
    #[ignore = "a run of its own, with JASKTV_TV=1"]
    fn a_tv_chooses_a_games_stream() {
        assert!(on_tv(), "set JASKTV_TV=1");
        let mut rt = runtime(View::Sport, (960.0, 540.0), |g| {
            let side = |n: &str| Club { name: n.into(), short: n.into(), ..Default::default() };
            let way = |n: i64| Way { title: format!("Channel {n}"), keys: vec![format!("p|{n}0"), format!("p|{n}1")], count: 2, quality: 400, ..Default::default() };
            g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), teams: true, ..Default::default() }], ..Default::default() };
            g.sport.events = vec![Event { id: "a".into(), sport: "nba".into(), title: "One at Two".into(), start: g.now + DAY, days: 1, sides: vec![side("One"), side("Two")], ways: vec![way(1), way(2)], ..Default::default() }];
            g.sport_at = f64::MAX;
        });
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        let mut press = |rt: &mut rune::Runtime<State>, key: rune::Key| {
            rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
            rt.key_up(rune::KeyEvent { key, mods: Default::default() });
            std::thread::sleep(Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
            for _ in 0..40 { rt.frame(1.0 / 60.0); }
            rt.core().focused_key().unwrap_or_default().to_string()
        };
        rt.update(|_, tx| tx.focus_when_shown("cell-a", true));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert_eq!(press(&mut rt, rune::Key::Enter), "way-0", "into the card at the best way");
        assert_eq!(press(&mut rt, rune::Key::Up), "ways-streams");
        assert_eq!(press(&mut rt, rune::Key::Enter), "sheet-row-0");
        // The best that works, then the four streams.
        let down: Vec<_> = (0..4).map(|_| press(&mut rt, rune::Key::Down)).collect();
        assert_eq!(down, ["sheet-row-1", "sheet-row-2", "sheet-row-3", "sheet-row-4"]);
        assert_eq!(press(&mut rt, rune::Key::Escape), "ways-streams", "Back to what opened it");
        assert!(rt.state.live.sheet.is_none());
    }

    /// `JASKTV_TV=1 cargo test a_tv_goes_down_a_season -- --ignored`: who won it, the awards, who led it, then the table.
    #[test]
    #[ignore = "a run of its own, with JASKTV_TV=1"]
    fn a_tv_goes_down_a_season() {
        assert!(on_tv(), "set JASKTV_TV=1");
        let mut rt = runtime(View::Sport, (960.0, 540.0), |g| {
            g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), season: true, ..Default::default() }], ..Default::default() };
            (g.sport_at, g.span, g.only) = (f64::MAX, Span::Season, Some("nba".into()));
            let feed = serde_json::json!({"label": "2025–26", "champions": [{"name": "A Team"}], "parts": [{"name": "Playoffs", "start": g.now - 60 * DAY, "end": g.now - 20 * DAY}],
                "boards": [{"name": "Awards", "rows": [{"what": "MVP", "name": "One"}, {"what": "Rookie", "name": "Two"}]}, {"name": "Points", "rows": [{"name": "One", "value": "30"}]}],
                "tables": [{"name": "East", "columns": ["W"], "rows": [[{"names": ["A Team"]}, ["60"]]]}]});
            for back in [0, 1] { g.seasons.insert(("nba".into(), back), (f64::MAX, Some(serde_json::from_value::<SeasonFeed>(feed.clone()).unwrap().read()))); }
        });
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        rt.update(|_, tx| tx.focus_when_shown("season-champion", true));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        let down = [(); 3].map(|_| {
            rt.key(rune::KeyEvent { key: rune::Key::Down, mods: Default::default() });
            rt.key_up(rune::KeyEvent { key: rune::Key::Down, mods: Default::default() });
            std::thread::sleep(Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
            for _ in 0..40 { rt.frame(1.0 / 60.0); }
            rt.core().focused_key().unwrap_or_default().to_string()
        });
        assert_eq!(down, ["award-0-0", "leader-0", "stand-0-0"]);
    }

    /// `JASKTV_TV=1 cargo test a_tv_has_the_desktops_week -- --ignored`: the bar over Live TV is the size it is on Home,
    /// and the remote goes down into the week, opens a game, goes into its card, and Back returns it to the game.
    #[test]
    #[ignore = "a run of its own, with JASKTV_TV=1"]
    fn a_tv_has_the_desktops_week() {
        fn at(rt: &rune::Runtime<State>, key: &str) -> Option<[f32; 4]> { rt.presented(key).map(|r| r.0) }
        assert!(on_tv(), "set JASKTV_TV=1");
        let mut rt = runtime(View::Sport, (960.0, 540.0), |g| {
            let side = |n: &str| Club { name: n.into(), short: n.into(), ..Default::default() };
            let start = g.now.div_euclid(DAY) * DAY + DAY;
            let game = |n: i64| Event { id: format!("g{n}"), sport: "nba".into(), title: format!("Game {n}"), start: start + n * HOUR, days: 1, sides: vec![side("Home"), side("Away")], ..Default::default() };
            g.sport = SportFeed { loaded: true, followed: vec!["nba".into()], sports: vec![SportInfo { key: "nba".into(), label: "NBA".into(), teams: true, ..Default::default() }], events: (0..6).map(game).collect(), ..Default::default() };
            g.sport_at = f64::MAX;
        });
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        let size = |rt: &rune::Runtime<State>, key: &str| at(rt, key).map(|r| r.map(|v| v * rt.core().zoom()));
        let bar = size(&rt, "nav-3").unwrap();
        let cell = size(&rt, "cell-g0").expect("the week is what shows");
        assert!(cell[2] * 7.0 < 960.0 && cell[1] < 540.0, "{cell:?}");
        let mut press = |rt: &mut rune::Runtime<State>, key: rune::Key| {
            rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
            rt.key_up(rune::KeyEvent { key, mods: Default::default() });
            std::thread::sleep(Duration::from_millis(90)); // `tv_arrow_gate` goes by the wall clock
            for _ in 0..40 { rt.frame(1.0 / 60.0); }
            rt.core().focused_key().unwrap_or_default().to_string()
        };
        rt.update(|_, tx| tx.focus_when_shown("nav-3", true));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        // Row by row, and in the same column among the games.
        let down: Vec<_> = (0..4).map(|_| press(&mut rt, rune::Key::Down)).collect();
        assert_eq!(down, ["live-tab-0", "cell-g0", "cell-g2", "cell-g4"]);
        press(&mut rt, rune::Key::Up);
        // The line over the week: the tabs, the sports, the way to choose them, and the spans.
        rt.update(|_, tx| tx.focus_when_shown("live-tab-2", true));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        let along: Vec<_> = (0..9).map(|_| press(&mut rt, rune::Key::Right)).collect();
        assert_eq!(along, ["sport-all", "sport-nba", "sport-choose", "week-back", "week-on", "sport-span-Week", "sport-span-Month", "sport-span-Season", "sport-span-Season"]);
        rt.update(|_, tx| tx.focus_when_shown("cell-g2", true));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert_eq!(press(&mut rt, rune::Key::Right), "cell-g3");
        assert_eq!(press(&mut rt, rune::Key::Down), "cell-g5");
        assert_eq!(press(&mut rt, rune::Key::Up), "cell-g3");
        assert_eq!(press(&mut rt, rune::Key::Enter), "remind", "OK opens the game, and goes into its card: no way to watch it yet, so its reminder");
        assert!(at(&rt, "week-panel").is_some());
        // Row by row through the card, and out of it to the next line, in the same column.
        assert_eq!(press(&mut rt, rune::Key::Up), "week-panel-more");
        assert_eq!(press(&mut rt, rune::Key::Enter), "week-panel-more", "More detail keeps the remote");
        assert!(rt.state.prefs.game_detail);
        assert_eq!(press(&mut rt, rune::Key::Down), "remind");
        assert_eq!(press(&mut rt, rune::Key::Down), "cell-g5");
        assert_eq!(press(&mut rt, rune::Key::Up), "remind");
        assert_eq!(press(&mut rt, rune::Key::Up), "week-panel-more");
        assert_eq!(press(&mut rt, rune::Key::Enter), "week-panel-more", "and so does Less");
        assert!(!rt.state.prefs.game_detail);
        press(&mut rt, rune::Key::Down);
        assert_eq!(press(&mut rt, rune::Key::Escape), "cell-g3", "Back closes it");
        assert!(at(&rt, "week-panel").is_none());
        let up = [(); 3].map(|_| press(&mut rt, rune::Key::Up));
        assert!(up[0] == "cell-g1" && up[1].starts_with("sport-") && up[2] == "nav-3", "{up:?}");
        rt.update(|_, tx| tx.focus_when_shown("live-tab-0", true));
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        for (tab, view) in [("live-tab-1", View::Tv), ("live-tab-2", View::Guide)] {
            assert_eq!(press(&mut rt, rune::Key::Right), tab);
            assert_eq!(press(&mut rt, rune::Key::Enter), tab, "a tab keeps the remote when it opens");
            assert!(rt.state.live.view == view);
        }
        for _ in 0..2 { press(&mut rt, rune::Key::Left); }
        assert_eq!(press(&mut rt, rune::Key::Enter), "live-tab-0");
        // A month: into it at today, and down it in the same column.
        rt.update(|s, tx| { s.live.span = Span::Month; tx.focus_when_shown("month-on", true); tx.instant(); });
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        let today = rt.state.live.today();
        rt.state.nav_x = None;
        let first = press(&mut rt, rune::Key::Down);
        assert!(first.strip_prefix("month-").is_some_and(|d| d.parse::<i64>().is_ok()), "{first}");
        for _ in 0..6 { press(&mut rt, rune::Key::Down); }
        let last = rt.core().focused_key().unwrap_or_default().to_string();
        assert!(last.strip_prefix("month-").and_then(|d| d.parse::<i64>().ok()).is_some_and(|d| d + 7 > month_first(today, 1)), "the last week: {last}");
        rt.update(|s, tx| { s.live.span = Span::Week; tx.focus_when_shown("live-tab-0", true); tx.instant(); });
        // Every channel: rows far down the list aren't built until the remote gets there.
        rt.update(|s, tx| { s.live.browse = browse(400); s.live.browse_at = f64::MAX; s.live.channel_kind = Some("Entertainment"); s.live.view = View::Channels; tx.focus_when_shown("kind-all", true); tx.instant(); });
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        let mut been = Vec::new();
        for _ in 0..14 {
            let on = press(&mut rt, rune::Key::Down);
            let r = size(&rt, &on).unwrap_or_default();
            assert!(on.starts_with("chan-") && r[1] > 60.0 && r[1] + r[3] <= 540.0, "{on} at {r:?} after {been:?}");
            assert!(!been.contains(&on));
            been.push(on);
        }
        // The button for the rest goes as it's pressed: the remote goes on to the first of them.
        rt.update(|s, tx| { s.live.channel_kind = None; tx.focus_when_shown("kind-all", true); tx.instant(); });
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert_eq!(press(&mut rt, rune::Key::Down), "all-Entertainment-all");
        let on = press(&mut rt, rune::Key::Enter);
        assert!(on.starts_with("chan-") && at(&rt, "all-Entertainment-all").is_none(), "{on}");
        rt.update(|s, tx| { s.live.view = View::Sport; tx.focus_when_shown("live-tab-0", true); tx.instant(); });
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        assert_eq!(press(&mut rt, rune::Key::Up), "nav-3", "up to the page's own place in the bar");
        rt.update(|s, tx| { s.dest = Dest::Home; tx.instant(); });
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        let home = size(&rt, "nav-3").unwrap();
        assert!(bar.iter().zip(home).all(|(a, b)| (a - b).abs() < 1.5), "the bar stays as it is: {bar:?} {home:?}");
    }

    /// What Live TV costs with a very large playlist: the guide's whole window (`live.json`) as it comes, its groups, and an
    /// arrow held in it and on the pages. `JASKTV_ANSWERS` as for `live_page_cost`, with `JASKTV_TV=1`; `JASKTV_VIEWS=<core's
    /// folder>` times what is saved there too.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn live_big_cost() {
        assert!(on_tv(), "set JASKTV_TV=1");
        let ms = |t: std::time::Instant| t.elapsed().as_secs_f64() * 1e3;
        let bytes = std::fs::read(std::path::PathBuf::from(std::env::var("JASKTV_ANSWERS").unwrap()).join("live.json")).unwrap();
        if let Ok(dir) = std::env::var("JASKTV_VIEWS") {
            for (what, from) in [("that half hour", std::env::var("JASKTV_FROM").unwrap_or_default()), ("another half hour", "5".into())] {
                let t = std::time::Instant::now();
                let found = jasktv_core::cached_view(dir.as_ref(), &jasktv_core::view_key(&["live"], &[("from", &from)]));
                let read = ms(t);
                println!("BIG the saved window for {what}: read {read:.1} ms, found {}, and parsed {:.1}", found.is_some(), found.map_or(0.0, |x| { let t = std::time::Instant::now(); let _ = serde_json::from_str::<Whole>(&x).unwrap(); ms(t) }));
            }
        }
        let read = || { let t = std::time::Instant::now(); let w: Whole = serde_json::from_slice(&bytes).unwrap(); (w, ms(t)) };
        let mut rt = runtime(View::Guide, (960.0, 540.0), |g| { answered(g); g.refresh = f64::MAX; });
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        let then = |rt: &mut rune::Runtime<State>, what: &str, f: &dyn Fn(&mut State, &mut Tx)| {
            let t = std::time::Instant::now();
            rt.update(|s, tx| f(s, tx));
            let handled = ms(t);
            let t = std::time::Instant::now();
            rt.frame(1.0 / 60.0);
            let first = ms(t);
            for _ in 0..40 { rt.frame(1.0 / 60.0); }
            println!("BIG {what}: handled {handled:.1} ms, then a frame of {first:.1}; {} rows, {} elements", rt.state.live.rows.len(), rt.core().tree.iter_nodes().count());
        };
        for n in ["first", "again"] {
            let (w, parsed) = read();
            println!("BIG {n}: {} MB parsed off the UI's thread in {parsed:.1} ms", bytes.len() / 1_000_000);
            let w = std::cell::RefCell::new(Some(w));
            then(&mut rt, &format!("the window comes, {n}"), &|s, tx| { let clock = s.clock; apply_window(&mut s.live, clock, w.borrow_mut().take().unwrap(), tx); s.live.refresh = f64::MAX; });
        }
        then(&mut rt, "nothing changed", &|_, _| {});
        let all = rt.state.live.groups.len();
        println!("BIG {all} groups");
        then(&mut rt, "the list of groups opens", &|s, _| s.live.picker = Some(Picker::Group));
        crate::tests::held(&mut rt, "down the groups", rune::Key::Down, 3.0);
        let place = |rt: &rune::Runtime<State>, f: fn(&Group) -> bool| rt.state.live.groups.iter().position(f).unwrap();
        for (what, at) in [("a kind", place(&rt, |g| matches!(g, Group::Genre(Genre::News)))), ("a country", place(&rt, |g| matches!(g, Group::Region(_)))), ("a category", all - 1), ("all of them", 0)] {
            then(&mut rt, &format!("group: {what}"), &|s, tx| select_group(s, at, tx));
        }
        let land_on = |rt: &mut rune::Runtime<State>, stop: String| { rt.update(|_, tx| tx.focus_when_shown(stop, true)); for _ in 0..40 { rt.frame(1.0 / 60.0); } };
        then(&mut rt, "from the half hour it is", &|s, _| { let g = &mut s.live; g.origin = g.now - g.now % (30 * MIN); g.version += 1; });
        let first = format!("now-{}", rt.state.live.station(0).unwrap().key);
        land_on(&mut rt, first);
        crate::tests::held(&mut rt, "down the guide", rune::Key::Down, 4.0);
        crate::tests::held(&mut rt, "along the guide", rune::Key::Right, 3.0);
        crate::tests::held(&mut rt, "back along it", rune::Key::Left, 3.0);
        for (name, view, stop) in [("TV", View::Tv, "live-tab-1"), ("All channels", View::Channels, "kind-all"), ("Your channels", View::Picker, "pick-kind-Main channels"), ("Sport", View::Sport, "live-tab-0")] {
            let mut rt = runtime(view.clone(), (960.0, 540.0), |g| { answered(g); g.more.insert("all-Entertainment".into()); g.more.insert("all-Main channels".into()); });
            rt.hooks.on_key_capture = Some(crate::on_key);
            rt.hooks.on_key_up_capture = Some(crate::on_key_up);
            then(&mut rt, &format!("{name}, built again"), &|_, _| {});
            land_on(&mut rt, stop.into());
            crate::tests::held(&mut rt, &format!("down {name}"), rune::Key::Down, 3.0);
        }
    }

    /// `JASKTV_ANSWERS=<folder of on, tv, gb and bbc .json> cargo test --release live_page_cost -- --ignored --nocapture`
    /// (and `JASKTV_TV=1`): what building each page again costs with real answers.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn live_page_cost() {
        let sizes: &[(&str, f32, f32)] = if on_tv() { &[("tv", 960.0, 540.0)] } else { &[("desktop", 1440.0, 900.0), ("phone", 384.0, 832.0)] };
        for &(what, w, h) in sizes {
            for (name, view) in [("Sport", View::Sport), ("TV", View::Tv), ("Channels", View::Channels), ("Picker", View::Picker), ("Choose", View::Choose)] {
                let t = std::time::Instant::now();
                let mut rt = runtime(view, (w, h), |g| {
                    answered(g);
                    g.more.insert("all-Entertainment".into());
                });
                let first = t.elapsed();
                let mut cost: Vec<f64> = (0..60).map(|_| {
                    rt.update(|_, _| {});
                    let t = std::time::Instant::now();
                    rt.frame(1.0 / 60.0);
                    t.elapsed().as_secs_f64() * 1e3
                }).collect();
                cost.sort_by(f64::total_cmp);
                println!("page {what} {name}: rebuilt in {:.2} ms (worst {:.2}), {} shapes, first shown {first:.0?}", cost[30], cost[59], rt.instances.len());
            }
        }
    }

    /// A TV's remote opens a round straight from its sport's line in the year view, and Back returns to it.
    #[test]
    fn a_tv_opens_a_year_round_from_its_line() {
        if !on_tv() { return; }
        let mut rt = runtime(View::Sport, (1440.0, 1000.0), |g| {
            let info = SportInfo { key: "f1".into(), label: "F1".into(), season: true, meeting: true, ..Default::default() };
            g.sport = SportFeed { loaded: true, followed: vec!["f1".into()], sports: vec![info], ..Default::default() };
            (g.sport_at, g.span, g.only) = (f64::MAX, Span::Season, None);
            let first = month_first(day_of(g.now), 0);
            let round = |n: i64| { let at = (first + 10 + n * 40) * DAY + DAY / 2; Round { title: format!("Round {n}"), start: at, end: at, ..Default::default() } };
            g.seasons.insert(("f1".into(), 0), (f64::MAX, Some(Season { label: "2026".into(), rounds: (0..4).map(|n| round(n)).collect(), ..Default::default() })));
        });
        rt.hooks.on_key_capture = Some(crate::on_key);
        rt.hooks.on_key_up_capture = Some(crate::on_key_up);
        let key = "round-at-f1-0-0";
        assert!(rt.presented(key).is_some(), "the round is drawn");
        let stops = rt.state.nav_rows.borrow().iter().find(|r| r.line == "lane-f1").map(|r| r.stops.clone()).expect("the lane's remote row");
        assert!(stops.contains(&key.to_string()), "its markers are stops: {stops:?}");
        rt.update(|_, tx| tx.focus_when_shown(key, true));
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert_eq!(rt.core().focused_key().as_deref(), Some(key));
        rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        rt.key_up(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.live.round.is_some(), "the round opened");
        rt.update(|s, tx| { assert!(s.live_back(tx)); });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert_eq!(rt.core().focused_key().as_deref(), Some(key), "Back returns to the round's marker");
    }

    /// The chooser's channel rows only build a card-key index when there are all-channels rows to look up, and borrow
    /// the cards' keys; only the open card's streams are copied when its own card has no keys.
    #[test]
    fn channel_rows_skip_the_index_without_browse_rows_and_copy_only_the_open_cards_streams() {
        let mut g = Guide::default();
        g.test_multiview_channels(&[("Channel One", "GB:one", "u|chan", "Evening News"), ("Channel Two", "GB:two", "u|two", "Now")]);
        let _ = take_channel_work();
        let rows = g.multiview_channels();
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Channel One", "Channel Two"]);
        assert_eq!(take_channel_work(), (0, 0), "no browse rows: no index built and no stream key copied");
        g.test_multiview_browse(&[("GB:one", "One"), ("GB:three", "Three")]);
        g.test_multiview_detail("Channel Three", "GB:three", &["u|three-a", "u|three-b"]);
        let _ = take_channel_work();
        let rows = g.multiview_channels();
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Channel One", "Channel Two", "Channel Three"],
            "browse repeats nothing and adds the open card's cached stream");
        assert_eq!(rows.iter().map(|r| r.item.media_key.as_str()).collect::<Vec<_>>(), ["live|u|chan", "live|u|two", "live|u|three-a"]);
        assert_eq!(take_channel_work(), (3, 2), "two TV cards and the open card indexed, only its two stream keys copied");
    }

    /// A guide programme carries its Record button, stream and pad; a remote press sets the rule.
    #[test]
    fn a_guide_programme_records_with_its_stream_and_pad() {
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) };
        let mut rt = runtime(View::Guide, size, |g| {
            g.refresh = f64::MAX;
            g.sport_at = f64::MAX;
            g.tv_at = f64::MAX;
            g.browse_at = f64::MAX;
            g.now_at = f64::MAX;
        });
        let mut start = 0;
        rt.update(|s, _| {
            s.rec.made_up = true;
            let t = s.live.now;
            start = t - 30 * MIN;
            let stop = start + 60 * MIN;
            s.live.data = Window {
                channels: vec![Channel { key: "p|1".into(), name: "One".into(), category: "News".into(), logo: None, favourite: false, schedule: Some(0), saved_order: None, group: None, header: false }],
                groups: vec![], schedules: vec![vec![(start, stop, "Long Show".into())]], from: start - DAY, until: stop + DAY,
                stale: false, preferred_regions: vec![], guide_loading: false, sorting: false, cached: false, categories: Default::default(),
            };
            s.live.origin = t - t % (30 * MIN);
            s.live.x = 0.0;
            s.live.group = Group::All;
            s.live.filter();
        });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        let key = format!("rec-guide-p|1-{start}");
        assert!(rt.presented(&key).is_some(), "the wide enough guide programme shows its Record button: {key}");
        rt.update(|_, tx| tx.focus(key.as_str(), true));
        for _ in 0..4 { rt.frame(1.0 / 60.0); }
        rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        rt.key_up(rune::KeyEvent { key: rune::Key::Enter, mods: Default::default() });
        for _ in 0..6 { rt.frame(1.0 / 60.0); }
        assert!(rt.state.rec.rules.contains(&format!("programme|p|1|{start}")), "the guide rule was recorded: {:?}", rt.state.rec.rules);
    }

    /// Guide cells use a compact Record icon with no pad label, so a title keeps its room; the icon follows the
    /// preview gate, the set badge and shows no recording for a past programme.
    #[test]
    fn guide_record_icons_keep_titles_and_follow_the_gate_set_state_and_past() {
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) };
        let mut rt = runtime(View::Guide, size, |g| {
            g.refresh = f64::MAX; g.sport_at = f64::MAX; g.tv_at = f64::MAX; g.browse_at = f64::MAX; g.now_at = f64::MAX;
        });
        let (mut long, mut short) = (0i64, 0i64);
        rt.update(|s, _| {
            s.rec.made_up = true;
            long = s.live.now + MIN;
            short = long;
            s.rec.rules.insert(format!("programme|p|3|{short}"));
            let ch = |key: &str, name: &str, schedule: usize| Channel { key: key.into(), name: name.into(), category: "News".into(), logo: None, favourite: false, schedule: Some(schedule), saved_order: None, group: None, header: false };
            s.live.data = Window {
                channels: vec![ch("p|2", "Two", 0), ch("p|3", "Three", 1)],
                groups: vec![],
                schedules: vec![vec![(long, long + 35 * MIN, "Long Show".into())], vec![(short, short + 25 * MIN, "Short Show".into())]],
                from: long - DAY, until: long + DAY,
                stale: false, preferred_regions: vec![], guide_loading: false, sorting: false, cached: false, categories: Default::default(),
            };
            s.live.origin = long;
            s.live.x = 0.0;
            s.live.group = Group::All;
            s.live.filter();
        });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        let (long_key, short_key) = (format!("rec-guide-p|2-{long}"), format!("rec-guide-p|3-{short}"));
        // The long show's title is not squeezed to nothing by a pad label, and no pad label is drawn in the cell.
        let title = rt.elements().into_iter().find(|e| e.text.as_deref() == Some("Long Show")).expect("the long programme's title");
        assert!(title.rect[2] > 80.0, "the guide cell gives its title room: {:?}", title.rect);
        assert!(!rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Starts 2 min early"))), "the pad is help, not cell text");
        let help = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(long_key.as_str())).and_then(|e| e.help);
        assert_eq!(help.as_deref(), Some("Record · Starts 2 min early · Ends 5 min late"), "the icon keeps the pad in its help");
        let short_help = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(short_key.as_str())).and_then(|e| e.help);
        assert_eq!(short_help.as_deref(), Some("Recording set"), "a set narrow cell reads as recording set");
        crate::ui::settings::as_website(|| {
            let mut rt = runtime(View::Guide, size, |g| {
                g.refresh = f64::MAX; g.sport_at = f64::MAX; g.tv_at = f64::MAX; g.browse_at = f64::MAX; g.now_at = f64::MAX;
            });
            rt.update(|s, _| {
                s.rec.made_up = true;
                s.rec.rules.insert(format!("programme|p|3|{short}"));
                let ch = |key: &str, name: &str, schedule: usize| Channel { key: key.into(), name: name.into(), category: "News".into(), logo: None, favourite: false, schedule: Some(schedule), saved_order: None, group: None, header: false };
                s.live.data = Window {
                    channels: vec![ch("p|2", "Two", 0), ch("p|3", "Three", 1)], groups: vec![],
                    schedules: vec![vec![(long, long + 35 * MIN, "Long Show".into())], vec![(short, short + 25 * MIN, "Short Show".into())]],
                    from: long - DAY, until: long + DAY, stale: false, preferred_regions: vec![], guide_loading: false, sorting: false, cached: false, categories: Default::default(),
                };
                s.live.origin = long;
                s.live.x = 0.0;
                s.live.group = Group::All;
                s.live.filter();
            });
            for _ in 0..20 { rt.frame(1.0 / 60.0); }
            assert!(rt.presented(&long_key).is_none(), "the website preview shows no wide Record control");
            assert!(rt.presented(&short_key).is_none(), "nor a narrow one");
        });

        // Past and current programmes, and nothing for the past.
        let mut rt = runtime(View::Guide, size, |g| {
            g.refresh = f64::MAX; g.sport_at = f64::MAX; g.tv_at = f64::MAX; g.browse_at = f64::MAX; g.now_at = f64::MAX;
        });
        let mut past = 0i64;
        rt.update(|s, _| {
            s.rec.made_up = true;
            let t = s.live.now;
            let origin = t - 30 * MIN;
            past = origin;
            s.live.data = Window {
                channels: vec![Channel { key: "p|1".into(), name: "One".into(), category: "News".into(), logo: None, favourite: false, schedule: Some(0), saved_order: None, group: None, header: false }],
                groups: vec![],
                schedules: vec![vec![(origin, origin + 25 * MIN, "Past Show".into()), (origin + 25 * MIN, origin + 50 * MIN, "Current Show".into())]],
                from: origin - DAY, until: origin + DAY, stale: false, preferred_regions: vec![], guide_loading: false, sorting: false, cached: false, categories: Default::default(),
            };
            s.live.origin = origin;
            s.live.x = 0.0;
            s.live.group = Group::All;
            s.live.filter();
        });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(rt.presented(&format!("rec-guide-p|1-{past}")).is_none(), "a past programme offers no recording");
        assert!(rt.presented(&format!("rec-guide-p|1-{}", rt.state.live.now - 5 * MIN)).is_some(), "a programme on now offers recording");
    }

    /// A guide rebuild checks an unset and a set programme rule without formatting marks.
    #[test]
    fn guide_record_icons_check_their_rules_without_formatting_a_mark_per_frame() {
        let size = if on_tv() { (960.0, 540.0) } else if crate::ui::forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) };
        let mut rt = runtime(View::Guide, size, |g| {
            g.refresh = f64::MAX; g.sport_at = f64::MAX; g.tv_at = f64::MAX; g.browse_at = f64::MAX; g.now_at = f64::MAX;
        });
        let (mut unset, mut set) = (0i64, 0i64);
        rt.update(|s, _| {
            s.rec.made_up = true;
            unset = s.live.now + MIN;
            set = unset;
            s.rec.rules.insert(format!("programme|p|2|{set}"));
            let ch = |key: &str, name: &str, schedule: usize| Channel { key: key.into(), name: name.into(), category: "News".into(), logo: None, favourite: false, schedule: Some(schedule), saved_order: None, group: None, header: false };
            s.live.data = Window {
                channels: vec![ch("p|1", "One", 0), ch("p|2", "Two", 1)],
                groups: vec![],
                schedules: vec![vec![(unset, unset + 35 * MIN, "Unset Show".into())], vec![(set, set + 25 * MIN, "Set Show".into())]],
                from: unset - DAY, until: unset + DAY, stale: false, preferred_regions: vec![], guide_loading: false, sorting: false, cached: false, categories: Default::default(),
            };
            s.live.origin = unset;
            s.live.x = 0.0;
            s.live.group = Group::All;
            s.live.filter();
        });
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        let unset_key = format!("rec-guide-p|1-{unset}");
        let set_key = format!("rec-guide-p|2-{set}");
        let help_of = |rt: &rune::Runtime<State>, key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.help);
        assert_eq!(help_of(&rt, &unset_key).as_deref(), Some("Record · Starts 2 min early · Ends 5 min late"), "an unset guide icon is drawn");
        assert_eq!(help_of(&rt, &set_key).as_deref(), Some("Recording set"), "a set guide icon is drawn");
        crate::recordings::clear_mark_calls();
        // Rename the first channel so the counted window is known to rebuild the guide cells, not keep the old frame.
        rt.update(|s, _| { s.live.data.channels[0].name = "Renamed One".into(); s.live.version += 1; });
        for _ in 0..6 { rt.frame(1.0 / 60.0); }
        assert!(rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Renamed One"))), "the guide was rebuilt during the counted frames");
        assert_eq!(help_of(&rt, &unset_key).as_deref(), Some("Record · Starts 2 min early · Ends 5 min late"), "the rebuilt guide keeps its unset icon");
        assert_eq!(help_of(&rt, &set_key).as_deref(), Some("Recording set"), "the rebuilt guide keeps its set icon");
        assert_eq!(crate::recordings::mark_calls(), 0, "drawing guide record icons formatted marks");
    }
}

#[cfg(test)]
mod words_tests;
