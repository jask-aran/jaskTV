//! One horizontal offset for the ruler and every channel, with a frozen station column.
use super::*;
use serde::Deserialize;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MIN: i64 = 60_000;
const DAY: i64 = 1440 * MIN;
const ROW: f32 = 72.0;
const TILE: f32 = 210.0;
const SCALE: f32 = 5.0; // points per minute

/// Live-guide geometry in native points: the TV tokens (61pt rows, 179pt station
/// tiles, 4.25pt/min) on TV, the desktop values elsewhere. The 4.25pt/min scale
/// keeps programme widths in the same proportion as the former preview.
fn row_h() -> f32 { if on_tv() { tv_metrics::LIVE_ROW_H } else { ROW } }
fn tile_w() -> f32 { if on_tv() { tv_metrics::LIVE_TILE_W } else { TILE } }
fn live_scale() -> f32 { if on_tv() { tv_metrics::LIVE_SCALE } else { SCALE } }
const GRID: &str = "live-grid";

/// Live owns its own scroll viewports (no shared `"page"` wrapper in `browse`), so report
/// their vertical offset for the desktop header title fade. TV and phone keep their
/// existing Live scroll/header behaviour unchanged.
fn report_desktop_header_scroll(s: &mut State, y: f32) {
    if !on_tv() && !phone_layout() { s.set_tv_scroll(y); }
}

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
    #[serde(skip)]
    genre: Genre,
    #[serde(skip)]
    event_slot: bool,
    #[serde(skip)]
    region: String,
}

#[derive(Default, Deserialize)]
struct Window {
    channels: Vec<Channel>,
    schedules: Vec<Vec<(i64, i64, String)>>,
    from: i64,
    until: i64,
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    preferred_regions: Vec<String>,
    #[serde(default)]
    guide_loading: bool,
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

#[derive(Default)]
pub(crate) struct Guide {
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
    /// The timeline guide is a view behind the Live TV home, as in the Compose app.
    pub(crate) in_guide: bool,
    /// Categories hidden by the parental controls (empty when unlocked).
    hidden: Vec<String>,
    loaded: bool,
    search: String,
    search_rows: Vec<usize>,
    browse: Vec<(Genre, Vec<usize>)>,
    my_tv_rows: Vec<usize>,
    slot_rows: Vec<usize>,
    live_spots: Vec<Spot>,
    soon_spots: Vec<Spot>,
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
    #[cfg(not(any(windows, target_os = "android")))]
    {
        (t / MIN).rem_euclid(1440)
    }
}

fn time(t: i64) -> String {
    let m = local(t);
    format!("{:02}:{:02}", m / 60, m % 60)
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
    (t as f64 / MIN as f64) as f32 * live_scale()
}
fn millis(x: f32) -> i64 {
    (x / live_scale() * MIN as f32) as i64
}

const SPORT_WORDS: [&str; 18] = [
    "SPORT", "PPV", "EVENT", "ESPN", "NFL", "NBA", "NHL", "MLB", "SOCCER", "FOOTBALL", "CRICKET", "RACING", "UFC",
    "BOXING", "TENNIS", "GOLF", "FORMULA 1", "F1 TV",
];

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
    fn classify(ch: &Channel) -> Self {
        // Same provider-category fallback as Compose's LiveClassifier; prefer the
        // category over guesses from a channel's name.
        let category = ch.category.to_uppercase();
        let name = ch.name.to_uppercase();
        let has = |words: &[&str]| words.iter().any(|word| category.contains(word));
        if has(&["24/7"]) || name.starts_with("24/7") { Self::Loops }
        else if has(&["NEWS", "WEATHER", "BUSINESS"]) { Self::News }
        else if has(&SPORT_WORDS) { Self::Sports }
        else if has(&["KIDS", "CARTOON", "CHILD", "FAMILY"]) { Self::Kids }
        else if has(&["CINEMA", "MOVIE", "FILM"]) { Self::Movies }
        else if has(&["DOCU", "DOCS", "SCIENCE", "EDUCATION"]) { Self::Documentary }
        else if has(&["MUSIC"]) { Self::Music }
        else if has(&["RELIGI"]) { Self::Religious }
        else if has(&["LIFESTYLE", "COOKING", "TRAVEL", "SHOP"]) { Self::Lifestyle }
        else if has(&["LOCAL", "NBC", "CBS", "FOX NETWORK", "ABC NETWORK", "CW NETWORK"]) { Self::Local }
        else if has(&["ENTERTAINMENT", "GENERAL"]) { Self::Entertainment }
        else if name.contains("NEWS") { Self::News }
        else if SPORT_WORDS.iter().any(|word| name.contains(word)) { Self::Sports }
        else if name.contains("KIDS") || name.contains("CARTOON") { Self::Kids }
        else if name.contains("MOVIE") || name.contains("CINEMA") { Self::Movies }
        else { Self::Other }
    }
}

fn region_code(channel: &Channel) -> String {
    let category = channel.category.to_uppercase();
    let (prefix, theme) = category.split_once('|').unwrap_or(("", category.as_str()));
    let prefix = prefix.trim();
    let mixed = ["", "VIP", "4K", "8K", "TS", "WT", "ASIA", "24/7", "FOR ADULTS"];
    let code = if prefix == "ASIA" && ["HINDI", "TAMIL", "TELUGU", "PUNJABI", "MALAYALAM", "BENGALI", "INDIA", "BOLLYWOOD"]
        .iter().any(|word| theme.contains(word)) {
        "IN".to_string()
    } else if !mixed.contains(&prefix) && (2..=5).contains(&prefix.len()) && prefix.chars().all(|ch| ch.is_ascii_alphabetic()) {
        prefix.to_string()
    } else {
        channel.name.split([':', '|']).next().unwrap_or("").trim().to_uppercase()
    };
    match code.as_str() {
        "UK" => "GB".into(),
        "USA" => "US".into(),
        _ if (2..=5).contains(&code.len()) && code.chars().all(|ch| ch.is_ascii_alphabetic()) => code,
        _ => String::new(),
    }
}

fn region_name(code: &str) -> &str {
    match code {
        "AU" => "Australia", "US" => "United States", "GB" => "United Kingdom",
        "IN" => "India", "CA" => "Canada", "NZ" => "New Zealand",
        "IE" => "Ireland", "PK" => "Pakistan", "BD" => "Bangladesh",
        "FR" => "France", "DE" => "Germany", "ES" => "Spain", "IT" => "Italy",
        _ => code,
    }
}

fn is_sport(c: &Channel) -> bool { c.genre == Genre::Sports }
fn is_header(c: &Channel) -> bool {
    let n = c.name.trim();
    n.contains("###") || n.starts_with("===") || n.starts_with("***") || n.starts_with("---") || n.starts_with("★★★")
}
fn my_tv(c: &Channel) -> bool { c.saved_order.is_some() || c.favourite }

// Provider PPV/event slots often have real event names and no EPG. Keep named
// slots available without inventing a start time or claiming they're on air.
fn classify_named_slot(c: &Channel) -> bool {
    let category = c.category.to_uppercase();
    let name = c.name.to_uppercase();
    let slot = category.split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|word| matches!(word, "PPV" | "EVENT" | "EVENTS"));
    slot && !name.contains("NO EVENT") && !name.contains("OFF AIR")
        && !name.contains("ENDED") && !name.contains("REPLAY")
        && is_event(&c.name)
        && name.split_whitespace().filter(|word| word.chars().any(char::is_alphabetic)).count() >= 3
}

/// A programme that reads as a game or race rather than a magazine show or a replay.
fn is_event(title: &str) -> bool {
    let t = format!(" {} ", title.to_uppercase());
    let not = ["HIGHLIGHT", "REPLAY", "CLASSIC", "MAGAZINE", "PREVIEW", "REVIEW", "REWIND", "DOCUMENTARY", "TALK", "NEWS", "PROGRAMMING", "OFF AIR"];
    if not.iter().any(|k| t.contains(k)) {
        return false;
    }
    let yes = [" V ", " VS ", " VS. ", " V. ", " @ ", "LIVE", "GRAND PRIX", " GP ", "FINAL", "ROUND ", "QUALIFYING", " RACE", "MATCH", "TEST ", " CUP", "OPEN", "CHAMPIONSHIP", "PREMIER LEAGUE", " AFL", " NRL", " UFC", "FIGHT"];
    yes.iter().any(|k| t.contains(k))
}

impl Guide {
    /// The guide's grid is up, not Live's home or its search results (see `page`).
    pub(crate) fn guide_shown(&self) -> bool { self.in_guide && self.search.is_empty() }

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

    pub(crate) fn leave_guide(&mut self) -> bool {
        std::mem::take(&mut self.in_guide)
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
        self.browse = Genre::ALL.into_iter().map(|genre| (genre, Vec::new())).collect();
        self.my_tv_rows.clear();
        self.slot_rows.clear();
        for (i, channel) in self.data.channels.iter().enumerate() {
            if self.shown(i) {
                if my_tv(channel) { self.my_tv_rows.push(i); }
                if channel.event_slot { self.slot_rows.push(i); }
                if let Some((_, rows)) = self.browse.iter_mut().find(|(genre, _)| *genre == channel.genre) {
                    rows.push(i);
                }
            }
        }
        let preferred = &self.data.preferred_regions;
        let channels = &self.data.channels;
        for (_, rows) in &mut self.browse {
            rows.sort_by_key(|&i| (!preferred.contains(&channels[i].region), !my_tv(&channels[i])));
        }
        self.slot_rows.sort_by_key(|&i| (!preferred.contains(&channels[i].region), !my_tv(&channels[i])));
        self.my_tv_rows.sort_by_key(|&i| self.data.channels[i].saved_order.unwrap_or(i64::MAX));
        self.refresh_spots();
        self.refresh_search();
    }

    fn refresh_spots(&mut self) {
        self.live_spots = sport_spots(self, true);
        self.soon_spots = sport_spots(self, false);
    }

    pub(crate) fn set_search(&mut self, query: String) {
        self.search = query;
        self.refresh_search();
    }

    pub(crate) fn search_is_empty(&self) -> bool { self.search.is_empty() }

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
                // In the Sports & events group the search box drives this same list, so it stays
                // within sport (named PPV/event slots included) instead of matching everything.
                if self.group == Group::Sports && !is_sport(channel) && !channel.event_slot {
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

fn apply_window(g: &mut Guide, clock: f64, mut data: Window, tx: &mut Tx) {
    g.loaded = true;
    if data.cached {
        // The saved first view paints immediately; fetch the live window right after.
        g.refresh = clock + 0.5;
        tx.wake_after(Duration::from_millis(500));
    }
    for channel in &mut data.channels {
        channel.genre = Genre::classify(channel);
        channel.event_slot = classify_named_slot(channel);
        channel.region = region_code(channel);
    }
    g.error = None;
    if !data.cached && !data.channels.is_empty() && !data.guide_loading {
        g.refresh = clock + 60.0;
    }
    let names = data
        .channels
        .iter()
        .map(|c| c.category.clone())
        .collect::<std::collections::BTreeSet<_>>();
    g.data = data;
    g.set_groups(names);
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
            let names = self.live.data.channels.iter().map(|c| c.category.clone()).collect();
            self.live.set_groups(names);
            self.live.filter();
        }
        let g = &mut self.live;
        let t = now();
        let changed = g.now / MIN != t / MIN;
        g.now = t;
        if changed { g.refresh_spots(); }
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
                            if g.loaded {
                                // Keep the last good window visible; retry quietly instead of flashing an error.
                                g.refresh = s.clock + 10.0;
                            } else {
                                g.error = Some("Couldn’t refresh the guide. Retrying…");
                            }
                            tx.instant();
                        }
                    }
                },
            );
        }
        tx.wake_after_key(rune::WakeKey::new(0x4c495645), Duration::from_secs(10));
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

fn chip(title: &str) -> El {
    // TV only: a 41pt target (the native chip token) with a larger label. Desktop/phone
    // keep the exact 36pt/14pt chip.
    let tv = super::on_tv();
    el().h(if tv { tv_metrics::CHIP_H } else { 36.0 })
        .radius(if tv { 20.0 } else { 18.0 })
        .px(if tv { tv_metrics::CHIP_PX } else { 14.0 })
        .center()
        .fill(white(0.10))
        .hover_fill(white(0.19))
        .cursor(Cursor::Pointer)
        // Inner ring on TV (wash-only off TV): the call sites add `.tv()` for the
        // focusable/press treatment, then `.tv_inner_ring()` to keep the ring
        // inside the chip rather than spilling into the 8pt row gaps/wrap lines.
        .focusable(true).press_on_return().focus_fill(white(0.16)).tv_inner_ring()
        .child(label(title, if tv { tv_metrics::CHIP_LABEL } else { 14.0 }, 600.0, Color::WHITE).truncate())
}

fn select_group(s: &mut State, i: usize, tx: &mut Tx) {
    let Some(group) = s.live.groups.get(i) else { return };
    s.live.group = group.clone();
    s.live.filter();
    s.live.close_picker();
    tx.scroll_to_y(GRID, 0.0);
    tx.instant();
}

fn picker(g: &Guide, h: f32, width: f32) -> El {
    let group = g.picker == Some(Picker::Group);
    let count = if group { g.groups.len() } else { 4 };
    // TV only: 41pt rows (the native chip token) with a larger label, and the panel drops
    // a little further (below the taller controls/header) with its height capped from
    // that top, so the modal picker stays on the 540pt-tall logical viewport.
    // Desktop/phone keep the 38pt rows and offsets.
    let tv = super::on_tv();
    let row_h = if tv { tv_metrics::CHIP_H } else { 38.0 };
    let top_y = if group { 44.0 } else if tv { 88.0 } else { 90.0 };
    let max_h = if tv { (h - top_y - 14.0).max(row_h + 14.0) } else { (h - 108.0).max(row_h + 16.0) };
    let list = col()
        .key("guide-choices")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            row_h,
            move |_: &State, i| Cow::Owned(format!("choice-{group}-{i}")),
            move |s: &State, i| {
                let name = if group {
                    s.live.groups.get(i).map(Group::title).unwrap_or("")
                } else {
                    day(i as i64)
                };
                // The active group, or the day the guide is currently scrolled to (the same day
                // offset `guide_page` computes for its day chip), stays marked with a fill and a
                // check while focus moves elsewhere in the list. Focus itself is the soft wash
                // plus an inner ring (`.tv().tv_inner_ring()` below): the rows are flush-stacked
                // (pitch = row height, no gap), so an outside ring would spill over its neighbours.
                let selected = if group {
                    s.live.groups.get(i) == Some(&s.live.group)
                } else {
                    let current = (s.live.left() - s.live.now.div_euclid(MIN) * MIN + local(s.live.now) * MIN).div_euclid(DAY).max(0);
                    i as i64 == current
                };
                let shown = if selected { format!("{name}  ✓") } else { name.to_owned() };
                let mut choice = el().w_full()
                    .h(row_h)
                    .px(if tv { 12.0 } else { 10.0 })
                    .radius(if tv { 8.5 } else { 8.0 })
                    .justify_center()
                    .fill(if selected { white(0.18) } else { Color::TRANSPARENT })
                    .hover_fill(white(0.12))
                    .cursor(Cursor::Pointer)
                    .child(label(shown, if tv { tv_metrics::CHIP_LABEL } else { 14.0 }, 500.0, Color::WHITE).truncate())
                    .tv().tv_inner_ring()
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if group {
                            select_group(s, i, tx);
                        } else {
                            s.live.close_picker();
                            tx.scroll_to_x(GRID, px(i as i64 * DAY));
                        }
                    });
                // Opening the picker lands on the current group/day.
                if selected { choice = choice.autofocus(); }
                choice
            },
        );
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(el().w_full().h_full().on_press(|s: &mut State| {
            s.live.close_picker();
        }))
        .child({
            let panel = col()
                .key(if group { "live-groups" } else { "live-days" })
                .absolute(0.0, top_y)
                .w((if group { 330.0f32 } else { 180.0 }).min(width))
                .h((count as f32 * row_h + 16.0).min(max_h))
                .px(8.0)
                .py(8.0)
                .radius(15.0);
            // TV keeps its established opaque dark popover; phone/desktop use the shared
            // frosted glass so the picker matches menus and sheets.
            let panel = if tv {
                panel.fill(c(0x29292B)).border(1.0, white(0.18))
            } else {
                crate::components::glass_menu(panel, 24.0, 0.45)
            };
            // A modal popover, like the dropdown menus: focus traps inside, Escape/outside
            // press closes it (the full-screen press layer behind it keeps the mouse path).
            panel
                .modal(true, |s: &mut State| { s.live.close_picker(); })
                .directional_focus()
                .scroll(ScrollSpec::default())
                .child(list)
        })
}

fn station_row(s: &State, i: usize, width: f32) -> El {
    let g = &s.live;
    let Some(ch) = g.station(i) else { return el().h(row_h()) };
    let schedule = ch.schedule.and_then(|id| g.data.schedules.get(id));
    let mut details = ch.name.clone();
    if let Some(list) = schedule {
        for (start, stop, title) in list.iter().filter(|p| p.1 > g.now).take(2) {
            let when = if *start <= g.now { "Now".to_owned() } else { time(*start) };
            details.push_str(&format!("\n{when}  {title}  ·  until {}", time(*stop)));
        }
    }
    // TV only: the favourite star widens to a 37pt target; the station button beside it (its
    // sibling in the tile, never a parent) narrows by the same 9pt so the tile still fits tile_w().
    let star_w = if super::on_tv() { 37.0 } else { 34.0 };
    let mut station = row()
        .w(tile_w() - 6.0 - star_w)
        .h(row_h() - 6.0)
        .items_center()
        .gap(if super::on_tv() { 7.0 } else { 8.0 })
        .pl(if super::on_tv() { 9.0 } else { 10.0 })
        .cursor(Cursor::Pointer)
        .help(details)
        // Inner ring: the station button sits flush inside the tile, beside the
        // star with no gap, so an outside ring would spill over both.
        .tv().tv_inner_ring().on_press(move |s: &mut State| s.tune(i));
    if let Some(img) = ch.logo.as_ref().and_then(|url| s.images.get(&s.handle, url)) {
        station = station.child(el().size(if super::on_tv() { 32.0 } else { 38.0 }, if super::on_tv() { 32.0 } else { 38.0 }).pixels_fit(img.pixels(), SurfaceFit::Fit));
    }
    let station = station.child(
        label(&ch.name, if super::on_tv() { tv_metrics::CONTROL_LABEL_SM } else { 13.0 }, 600.0, Color::WHITE)
            .wrap()
            .max_lines(2)
            .grow(1.0)
            .shrink(),
    );
    let star = el()
        .size(star_w, row_h() - 6.0)
        .center()
        .cursor(Cursor::Pointer)
        .help("Toggle favourite")
        .child(label(
            if ch.favourite { "★" } else { "☆" },
            19.0,
            500.0,
            white(if ch.favourite { 1.0 } else { 0.55 }),
        ))
        // Inner ring: flush beside the station button inside the tile (see above).
        .tv().tv_inner_ring().on_press(move |s: &mut State| s.favourite(i));
    let tile = row()
        .size(tile_w() - 6.0, row_h() - 6.0)
        .radius(if super::on_tv() { 9.0 } else { 11.0 })
        .fill(white(0.09))
        .hover_fill(white(0.16))
        .child(station)
        .child(star);
    let left = g.left();
    let end = left + millis(width - tile_w());
    let mut line = el().size(width - tile_w(), row_h()).clip_rounded(0.0);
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
                format!("{}m left", (stop - g.now + MIN - 1) / MIN)
            } else {
                format!("{} – {}", time(*start), time(*stop))
            };
            let mut block = col()
                .absolute(x, 0.0)
                .size((w - 5.0).max(1.0), row_h() - 6.0)
                .radius(if super::on_tv() { 8.5 } else { 10.0 })
                .fill(white(if current { 0.17 } else { 0.075 }))
                .help(&format!("{title} · {info}"));
            if w > 26.0 {
                block = block
                    .px(10.0)
                    .justify_center()
                    .gap(4.0)
                    .child(label(title, if super::on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, Color::WHITE).truncate())
                    .child(label(info, if super::on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, white(0.68)).truncate());
            }
            if current {
                // Inner ring: the block sits flush at the line's top (y = 0) inside its
                // clip, so an outside ring's top segment would be clipped away. Ring-only:
                // focusability and the tune press are exactly as before.
                block = block
                    .cursor(Cursor::Pointer)
                    .hover_fill(white(0.26))
                    .border(1.0, white(0.33))
                    .tv().tv_inner_ring().on_press(move |s: &mut State| s.tune(i));
            }
            line = line.child(block);
        }
    }
    if !filled {
        let status = if g.data.guide_loading || left < g.data.from || end > g.data.until {
            "Loading guide…"
        } else {
            "No guide data"
        };
        line = line.child(
            row()
                .w_full()
                .h(row_h() - 6.0)
                .radius(if super::on_tv() { 8.5 } else { 10.0 })
                .fill(white(0.045))
                .hover_fill(white(0.12))
                .items_center()
                .px(if super::on_tv() { 12.0 } else { 14.0 })
                .gap(if super::on_tv() { 10.0 } else { 12.0 })
                .cursor(Cursor::Pointer)
                .help("Watch live")
                // Inner ring: flush at the line's top inside its clip (see the block above).
                .tv().tv_inner_ring().on_press(move |s: &mut State| s.tune(i))
                .child(label(&ch.name, if super::on_tv() { tv_metrics::BODY } else { 14.0 }, 500.0, white(0.85)).truncate().shrink())
                .child(label(status, if super::on_tv() { tv_metrics::CAPTION } else { 12.0 }, 400.0, white(0.5))),
        );
    }
    row().h(row_h()).pl(g.x.max(0.0)).gap(if super::on_tv() { 5.0 } else { 6.0 }).child(tile).child(line)
}

fn guide_page(s: &State, w: f32, h: f32) -> El {
    let g = &s.live;
    // TV only: the root sits at page_start() + 19, so take an extra 12pt off the width to keep
    // the guide's right edge inside the TV safe inset instead of 19pt from the edge (native
    // tokens: was 22 + 14pt of the 36pt inset at the preview scale).
    // Desktop/phone keep the exact width. The controls/header rows grow to fit the 41pt TV
    // chips; the grid height and now-line below derive from these, so all three move together.
    let tv = super::on_tv();
    let width = (w - page_start() - if tv { 49.0 } else { 44.0 }).max(300.0);
    let controls_h = if tv { tv_metrics::CHIP_H } else { 42.0 };
    let header_h = if tv { tv_metrics::CHIP_H } else { 46.0 };
    // Keep the grid clear of the phone's bottom tab pill (`foot` is 0 on desktop/TV): the root is
    // pinned below the header, so its height must stop above the bottom bar as well.
    let height = (h - super::page_header() - super::foot() - 26.0).max(160.0);
    let span = millis(width - tile_w());
    let left = g.left();
    // On a portrait phone the fixed chips (back, group, count, ‹/Now/›) total ~500pt and pushed
    // Now/› off-screen. Narrow layouts scroll the row horizontally instead (the Library chips
    // pattern, with end padding); wide/TV keep the spacer-pinned row exactly as before.
    let narrow_controls = !tv && width < 620.0;
    let mut controls = row()
        .w_full()
        .h(controls_h)
        .gap(8.0)
        .items_center();
    if narrow_controls { controls = controls.scroll_x().pr(16.0); }
    controls = controls
        .child(
            chip("‹  Live TV")
                .tv().tv_inner_ring()
                .on_press(|s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.live.in_guide = false;
                    s.live.close_picker();
                    tx.scroll_to_y("page", 0.0);
                    // Route key swaps Live-guide -> Live-home and this chip unmounts: land
                    // on the Live tab (nav-3, Dest::ALL index 3) instead of nav-0.
                    if on_tv() { tx.focus_when_shown("nav-3", true); }
                }),
        )
        .child(
            chip(&format!("{}  ▾", g.group.title()))
                .max_w(218.0)
                .tv().tv_inner_ring()
                .on_press(|s: &mut State| s.live.picker = Some(Picker::Group)),
        )
        .child(
            label(
                format!("{} channels", g.rows.len()),
                13.0,
                500.0,
                white(0.65),
            )
            .shrink()
            .truncate(),
        );
    if !narrow_controls { controls = controls.child(el().grow(1.0)); }
    if width >= 780.0 {
        controls = controls.child(label("Guide", 14.0, 600.0, white(0.8)).pr(10.0));
    }
    for (name, delta) in [("‹", -span), ("Now", 0), ("›", span)] {
        controls = controls.child(chip(name).tv().tv_inner_ring().on_press(move |s: &mut State, tx: &mut Tx| {
            let x = if delta == 0 {
                px((now() - s.live.origin).div_euclid(30 * MIN) * 30 * MIN)
            } else {
                s.live.x + px(delta)
            };
            tx.scroll_to_x(GRID, x.max(0.0));
        }));
    }
    // TV only: scope the controls row so Left/Right stay in it and Down enters the guide below.
    if tv { controls = controls.directional_focus(); }
    let ruler_w = width - tile_w();
    // clip_x (not clip_rounded): labels may extend past the right edge while paging
    // forward, and the horizontal clip marks that subtree as intentionally clipped, so
    // the overflow inspector exempts it. Partial ticks paint the same (clipped at the
    // edge); vertical glyph bounds inherit the enclosing clip, as before.
    let mut ruler = el().size(ruler_w, if tv { 39.0 } else { 46.0 }).clip_x();
    let first = left - left.rem_euclid(30 * MIN);
    for n in 0..=(span / (30 * MIN) + 1) {
        let t = first + n * 30 * MIN;
        let x = px(t - left);
        if x >= ruler_w { break; }
        ruler = ruler.child(label(time(t), if tv { 11.0 } else { 13.0 }, 500.0, white(0.74)).absolute(x, if tv { 12.0 } else { 14.0 }));
    }
    let days = (left - g.now.div_euclid(MIN) * MIN + local(g.now) * MIN)
        .div_euclid(DAY)
        .max(0);
    let header = row()
        .h(header_h)
        .items_center()
        .child(
            el().w(tile_w()).child(
                chip(&format!("{}  ▾", day(days)))
                    .tv().tv_inner_ring()
                    .on_press(|s: &mut State| s.live.picker = Some(Picker::Day)),
            ),
        )
        .child(ruler);
    let mut root = col()
        .absolute(page_start() + if tv { 19.0 } else { 22.0 }, super::page_header() + 8.0)
        .size(width, height)
        .child(controls)
        .child(header);
    if let Some(e) = g.error {
        root = root.child(label(e, if tv { 11.0 } else { 13.0 }, 500.0, white(0.8)).h(if tv { 20.0 } else { 24.0 }).max_w(width).truncate());
    }
    if g.rows.is_empty() {
        root = root.child(message(if g.pending {
            "Loading channels…"
        } else if matches!(g.group, Group::Favourites | Group::MyTv) {
            "Star a channel to add it here."
        } else if g.group == Group::Sports {
            "No sports channels in the guide right now."
        } else {
            "No channels yet. Checking for updates…"
        }));
    } else {
        let rows = col()
            .key("guide-rows")
            .w(width + px(3 * DAY))
            .growth(GrowthSpec::default())
            .virtual_rows(
                g.rows.len(),
                row_h(),
                |s: &State, i| {
                    Cow::Owned(s.live.station(i).map(|c| c.key.clone()).unwrap_or_default())
                },
                move |s: &State, i| station_row(s, i, width),
            )
            .virtual_rows_version(g.version);
        let mut grid_area = col()
            .key(GRID)
            .w_full()
            .h(height - controls_h - header_h - if g.error.is_some() { 24.0 } else { 0.0 })
            .scroll_xy()
            .on_scroll_offset_state(|s: &mut State, pos, tx| {
                if s.live.x == pos.offset[0] {
                    tx.live_only();
                } else {
                    s.live.x = pos.offset[0];
                    tx.instant();
                }
            })
            .child(rows);
        // TV only: scope the whole channels viewport (the `guide-rows` virtual rows inside it
        // are untouched) so Up/Down travel channel rows and Left/Right stay among that row's
        // station/block stops, falling out at the grid edge. Horizontal scrolling and pointer
        // behaviour are unchanged; station and star stay sibling stops in each tile.
        if tv { grid_area = grid_area.directional_focus(); }
        root = root.child(grid_area);
        let x = px(g.now - left);
        if x >= 0.0 && x < width - tile_w() {
            root = root.child(
                el().pin(Some(tile_w() + x), Some(controls_h + header_h - 4.0), None, Some(0.0))
                    .w(2.0)
                    .fill(white(0.78)),
            );
        }
    }
    if g.picker.is_some() {
        root = root.child(picker(g, height, width));
    }
    root
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    if !s.live.search.is_empty() { search_page(s, w) }
    else if s.live.in_guide { guide_page(s, w, h) } else { home(s, w, h) }
}

fn search_page(s: &State, w: f32) -> El {
    let g = &s.live;
    let inset = page_start() + content_inset();
    let mut page = col()
        .key("page")
        .w_full()
        .h_full()
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut State, pos, tx| {
            tx.live_only();
            report_desktop_header_scroll(s, pos.offset[1]);
        })
        .pt(super::live_page_top() + 8.0)
        .pb(48.0)
        .gap(12.0)
        .child(
            section_title(if g.group == Group::Sports {
                "Sports channels"
            } else {
                "Channels"
            })
            .pl(inset),
        );
    if g.search_rows.is_empty() {
        return page.child(
            label(
                if g.loaded {
                    "No channels or programmes match."
                } else {
                    "Loading channels…"
                },
                14.0,
                400.0,
                c(DIM),
            )
            .wrap()
            .max_w((w - inset - 16.0).max(120.0))
            .pl(inset),
        );
    }
    let columns = ((w - inset - 16.0) / 240.0).floor().max(1.0) as usize;
    for chunk in g.search_rows.chunks(columns) {
        let mut line = row().gap(10.0).pl(inset);
        for &ci in chunk {
            line = line.child(channel_tile(s, ci, ci));
        }
        page = page.child(line);
    }
    page
}

/// One thing to watch on the home: a channel and the programme on it (or about to be).
#[derive(Clone)]
struct Spot {
    ci: usize,
    prog: (i64, i64, String),
    more: usize,
}

/// Events on sports channels, one card per event (the same game on three channels is one card, "+2 channels").
fn sport_spots(g: &Guide, live: bool) -> Vec<Spot> {
    let horizon = g.now + 8 * 60 * MIN;
    let mut out: Vec<Spot> = Vec::new();
    let rows = g.browse.iter().find(|(genre, _)| *genre == Genre::Sports).map(|(_, rows)| rows.as_slice()).unwrap_or(&[]);
    for &ci in rows {
        let pick = if live {
            g.on_now(ci)
        } else {
            g.schedule(ci).iter().find(|p| p.0 > g.now && p.0 <= horizon && is_event(&p.2))
        };
        let Some(prog) = pick.filter(|p| is_event(&p.2)) else { continue };
        match out.iter_mut().find(|o| o.prog.2.eq_ignore_ascii_case(&prog.2) && (o.prog.0 - prog.0).abs() < 30 * MIN) {
            Some(o) => o.more += 1,
            None => out.push(Spot { ci, prog: prog.clone(), more: 0 }),
        }
    }
    if live {
        // Favourite channels first, then the game nearest its end (most likely to be under way and worth catching).
        out.sort_by_key(|o| (!g.data.channels[o.ci].favourite, o.prog.1));
    } else {
        out.sort_by_key(|o| o.prog.0);
    }
    out.truncate(16);
    out
}

/// A colour per name, so each event's card has its own (sport has no posters).
fn tint(name: &str) -> u32 {
    const SET: [u32; 8] = [0x1D3B6E, 0x6B1E2E, 0x0F5446, 0x5A3A0E, 0x3F2466, 0x0E4A5E, 0x5E1F4F, 0x2F4A16];
    let h = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    SET[h as usize % SET.len()]
}

fn logo(s: &State, ch: &Channel, size: f32) -> El {
    match ch.logo.as_ref().and_then(|url| s.images.get(&s.handle, url)) {
        Some(img) => el().size(size, size).pixels_fit(img.pixels(), SurfaceFit::Fit),
        None => el().size(size, size),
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

fn when(g: &Guide, p: &(i64, i64, String)) -> String {
    if p.0 <= g.now {
        format!("Live  ·  {}m left", (p.1 - g.now + MIN - 1) / MIN)
    } else {
        // Within the next eight hours, an earlier clock time than now is tomorrow.
        if local(p.0) >= local(g.now) { format!("Starts {}", time(p.0)) } else { format!("{} {}", day(1), time(p.0)) }
    }
}

fn progress(g: &Guide, p: &(i64, i64, String), w: f32) -> El {
    let f = ((g.now - p.0) as f32 / (p.1 - p.0).max(1) as f32).clamp(0.0, 1.0);
    el().w(w).h(3.0).radius(1.5).fill(white(0.2)).child(el().h_full().w(w * f).radius(1.5).fill(Color::WHITE))
}

/// Growth slot for the Live home cards, the media-card model from ui.rs (`media_card`): constant
/// vertical padding reserves the scaled card's top/bottom margin so growth never clips and focusing
/// never moves anything vertically; off TV, horizontal padding only while the card is focused
/// (hover growth stays paint-only — a hover pad moves the hit rect out from under a stationary
/// pointer and oscillates; see `card_grow_pads` in ui.rs), so neighbours in a scroll strip slide
/// aside instead of the grown card overlapping or clipping.
/// `horizontal` is off for the full-width hero (no horizontal neighbours to push, and its growth
/// paints into the page margins instead of widening a full-width card past the viewport edge).
/// On TV the slot is focus-independent like the media-card TV slots: no horizontal pad ever (the
/// paint scale grows into the strip gap instead, and the strip's end padding reserves the
/// overhang), so a focus/hover change neither rebuilds nor reflows the Live page — off TV the
/// dynamic pad and its layout animation stay exactly as before.
fn growth_slot(s: &State, key: &str, w: f32, h: f32, horizontal: bool, card: El) -> El {
    // Shared card curve (ui.rs): 60ms on TV — settles within the ≥60ms key-repeat
    // step, so held arrows never leave the previous card still growing — and the
    // original 80ms off TV, where this slot's pad animation is unchanged. The
    // layout spring below stays 80ms everywhere, as in the ui.rs slots.
    let grow_curve = card_grow_curve();
    let extra = (card_grow(s) - 1.0).max(0.0);
    let pad_y = h * extra * 0.5 + 1.0;
    let pad_x = if horizontal && !on_tv() && card_grow_focused(s, key) { w * extra * 0.5 } else { 0.0 };
    let slot = el().key(format!("{key}-slot")).w(w + 2.0 * pad_x)
        .pl(pad_x).pr(pad_x).pt(pad_y).pb(pad_y)
        .motion(rune::Spring::new(0.08, 0.0)).frame_motion(grow_curve);
    let slot = if on_tv() { slot } else { slot.animate_layout() };
    slot.child(card)
}

/// Largest centre-scale growth for the full-width hero whose grown paint *plus* the
/// outside focus ring (`TV_FOCUS_RING_GAP + TV_FOCUS_RING_W` past the paint edge, the
/// `.tv()` ring) stays inside the tighter of the hero's left/right clearances to the
/// window edge: overhang per side is `(scale - 1) * card_w / 2`, so the cap leaves
/// exactly `min(left, right)` for overhang + ring. Degenerate geometry (no room past
/// the ring itself, or an empty card) caps at no growth rather than below 1.
fn hero_grow_cap(card_w: f32, left: f32, right: f32) -> f32 {
    let ring = TV_FOCUS_RING_GAP + TV_FOCUS_RING_W;
    let clear = left.min(right) - ring;
    if card_w <= 0.0 || clear <= 0.0 {
        return 1.0;
    }
    1.0 + 2.0 * clear / card_w
}

/// The large card for the first live event (or a favourite channel when no game is on).
/// `left`/`right` are the hero box's clearances to the window edges (the caller passes
/// its inset and the remaining right margin), for the TV growth cap below.
fn hero_card(s: &State, spot: &Spot, w: f32, left: f32, right: f32) -> El {
    let g = &s.live;
    let ch = &g.data.channels[spot.ci];
    let big = w >= 560.0;
    // The bottom-pinned column (badge, up to two title lines, facts, progress, Watch pill) needs
    // ~200pt on a phone even with tighter gaps, so the old 170pt floor clipped wrapped titles at
    // phone width. The 212pt floor fits the capped two-line compact column (see gaps/bottom below)
    // at any phone width; wide/TV widths keep the 0.42 aspect up to 360pt, where it all fits easily.
    let h = (w * 0.42).clamp(212.0, 360.0);
    let ci = spot.ci;
    let mut facts = format!("{}  ·  {}", ch.name, when(g, &spot.prog));
    if spot.more > 0 {
        facts.push_str(&format!("  ·  +{} channel{}", spot.more, if spot.more == 1 { "" } else { "s" }));
    }
    let grow = card_grow_curve();
    // TV only: cap the paint growth so the grown edge plus its outside focus ring
    // clears the window edge (at the TV geometry the uncapped 8% default already
    // paints ~36pt/side past a 16pt right margin, clipping the ring). Off TV the
    // requested growth is unchanged. The slot's vertical pad still reserves the
    // requested growth, so layout does not move either way.
    let grow_scale = if on_tv() { card_grow(s).min(hero_grow_cap(w, left, right)) } else { card_grow(s) };
    let text = col().gap(if big { 8.0 } else { 6.0 }).max_w(w - 48.0 - if big { 150.0 } else { 0.0 })
        .child(row().h(22.0).px(8.0).radius(5.0).items_center().fill(c(0xD3242C)).child(label("LIVE", 12.0, 800.0, Color::WHITE)))
        .child(label(spot.prog.2.clone(), if big { 30.0 } else { 22.0 }, 800.0, Color::WHITE).wrap().max_lines(2))
        .child(label(facts, 13.0, 500.0, white(0.82)).truncate())
        .child(progress(g, &spot.prog, 160.0))
        .child(row().pt(if big { 6.0 } else { 4.0 }).child(super::pill("Watch", &icons::PLAY, true)));
    let mut card = el().key("live-hero").w(w).h(h).radius(16.0).clip_rounded(16.0).fill(c(tint(&spot.prog.2)))
        .cursor(Cursor::Pointer).hover_scale(grow_scale).hover_motion(grow, grow)
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).gradient(black(0.05), black(0.7)))
        .child(text.pin(Some(24.0), None, None, Some(if big { 22.0 } else { 16.0 })));
    if big {
        card = card.child(col().pin(None, Some(0.0), Some(28.0), Some(0.0)).justify_center().child(logo(s, ch, 120.0)));
    }
    let card = card.tv().on_press(move |s: &mut State| watch(s, ci));
    growth_slot(s, "live-hero", w, h, false, card)
}

fn event_card(s: &State, spot: &Spot, n: usize, line: &str) -> El {
    const W: f32 = 280.0;
    let g = &s.live;
    let ch = &g.data.channels[spot.ci];
    let ci = spot.ci;
    let mut sub = ch.name.clone();
    if spot.more > 0 {
        sub.push_str(&format!("  +{}", spot.more));
    }
    let live = spot.prog.0 <= g.now;
    let mut body = col().pin(Some(12.0), None, Some(12.0), Some(12.0)).gap(4.0)
        .child(label(spot.prog.2.clone(), 15.0, 700.0, Color::WHITE).wrap().max_lines(2))
        .child(label(when(g, &spot.prog), 12.0, 600.0, if live { c(0xFF8A8F) } else { white(0.75) }).truncate())
        .child(label(sub, 12.0, 500.0, white(0.65)).truncate());
    if live {
        body = body.child(progress(g, &spot.prog, W - 24.0));
    }
    let key = format!("{line}-{n}");
    let grow = card_grow_curve();
    let focus_key = key.clone();
    let hover_key = key.clone();
    // Fixed-rail TV cap (`card_paint_grow`, ui.rs): this 280pt card sits in a 12pt-gap
    // strip whose TV slot reserves no horizontal pad (`growth_slot` above), so uncapped
    // growth paints over neighbours past the 8% step (10% = 14pt/side, 15% = 21pt). These
    // cards only ever ride the plain `carousel()` strip, never a rotating rail, so the
    // rotating flag is false (a rotating slot would reserve the grown width itself).
    // Off TV the helper returns the requested growth and the dynamic slot pad fills it.
    // The focus ring is inner (`.tv_inner_ring()` below), as on media cards drawn on
    // their art: at the cap the grown paint already stops 1pt short of the neighbour,
    // so the usual outside ring (3.5pt past the paint edge) would paint 2.5pt over
    // the neighbour's art. Flush inside, the ring reaches 0pt into the gap and can
    // never clip at the strip edge either; the white band on the dark tint/gradient
    // stays unmistakable.
    let card = el().key(key.clone()).w(W).h(W * 9.0 / 16.0).radius(12.0).clip_rounded(12.0).fill(c(tint(&spot.prog.2)))
        .cursor(Cursor::Pointer).hover_scale(card_paint_grow(s, W, false)).hover_motion(grow, grow)
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).gradient(black(0.0), black(0.75)))
        .child(logo(s, ch, 34.0).pin(None, Some(10.0), Some(10.0), None))
        .child(body)
        .tv().tv_inner_ring()
        // Feed the growth slot's active state, as media cards do via tv_follow/hover.
        // On TV the slot geometry above is focus-independent, so neither change is read by
        // `view` there: live-only, no Live-page rebuild or layout reflow per focus move.
        .on_focus_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            if on { s.card_grow_focus = Some(focus_key.clone()); }
            else if s.card_grow_focus.as_deref() == Some(focus_key.as_str()) { s.card_grow_focus = None; }
            if on_tv() { tx.live_only(); }
        })
        .on_hover_change(move |s: &mut State, on: bool, tx: &mut Tx| {
            if on { s.card_grow_hover = Some(hover_key.clone()); }
            else if s.card_grow_hover.as_deref() == Some(hover_key.as_str()) { s.card_grow_hover = None; }
            if on_tv() { tx.live_only(); }
        })
        .on_press(move |s: &mut State| watch(s, ci));
    growth_slot(s, &key, W, W * 9.0 / 16.0, true, card)
}

/// A saved channel: its logo, name and what's on, as the Compose app's My TV tiles.
fn channel_tile(s: &State, ci: usize, n: usize) -> El {
    const W: f32 = 230.0;
    let g = &s.live;
    let ch = &g.data.channels[ci];
    let now = g.on_now(ci);
    let mut info = col().gap(3.0).grow(1.0).shrink()
        .child(label(ch.name.clone(), 14.0, 700.0, Color::WHITE).truncate())
        .child(label(now.map(|p| p.2.clone()).unwrap_or_else(|| "Watch channel".into()), 12.0, 500.0, white(0.72)).truncate());
    if let Some(p) = now {
        info = info.child(progress(g, p, W - 90.0));
    }
    // Inner ring: these tiles ride the carousel strip, whose 2pt vertical padding is
    // thinner than the outside ring's 3.5pt extent, so the usual ring's top/bottom
    // segments clip at the strip's edge. Flush inside, the ring can never clip.
    row().key(format!("mytv-{n}")).w(W).h(76.0).px(12.0).gap(10.0).radius(12.0).items_center().fill(white(0.09))
        .hover_fill(white(0.17)).cursor(Cursor::Pointer)
        .child(logo(s, ch, 44.0)).child(info)
        .tv().tv_inner_ring().on_press(move |s: &mut State| watch(s, ci))
}

fn shelf(title: &str, sub: Option<String>, key: &str, cards: Vec<El>, s: &State) -> El {
    let mut head = row().gap(10.0).items_center().pl(page_start() + content_inset()).pt(10.0).child(section_title(title));
    if let Some(sub) = sub {
        head = head.child(label(sub, 13.0, 500.0, c(DIM)));
    }
    col().key(key.to_string()).w_full().gap(10.0).child(head).child(carousel(s, format!("{key}-row"), cards))
}

fn home(s: &State, w: f32, _h: f32) -> El {
    let g = &s.live;
    let inset = page_start() + content_inset();
    let mut page = col().key("page").w_full().h_full().scroll(ScrollSpec { stick_bottom: false })
        .on_scroll_offset_state(|s: &mut State, pos, tx| {
            tx.live_only();
            report_desktop_header_scroll(s, pos.offset[1]);
        })
        .pt(super::live_page_top() + 8.0).pb(48.0).gap(14.0);
    // Stable keys on the chips (`chip()` itself is keyless): the edge clamp below
    // identifies the row ends by key, and a keyed Guide chip is what a future
    // top-bar Down redirect (ui.rs `tv_topbar_down_target`, which declines for Live
    // today and leaves spatial Down to land on the rightmost chip) can target.
    let mut top = row().gap(8.0).items_center().pl(inset).flex_wrap()
        .child(chip("Guide").key("live-guide-chip").tv().tv_inner_ring().on_press(|s: &mut State, tx: &mut Tx| {
            s.live.group = Group::All;
            s.live.filter();
            s.live.in_guide = true; report_desktop_header_scroll(s, 0.0);
            tx.instant();
            tx.scroll_to_y(GRID, 0.0);
        }));
    let mut last_chip = "live-mytv-chip".to_string();
    for (name, group, key) in [("Sports guide", Group::Sports, "live-sports-chip"), ("My TV guide", Group::MyTv, "live-mytv-chip")] {
        top = top.child(chip(name).key(key).tv().tv_inner_ring().on_press(move |s: &mut State, tx: &mut Tx| {
            s.live.group = group.clone();
            s.live.filter();
            s.live.in_guide = true; report_desktop_header_scroll(s, 0.0);
            tx.instant();
            tx.scroll_to_y(GRID, 0.0);
        }));
    }
    for (i, code) in g.data.preferred_regions.iter().enumerate() {
        let group = Group::Region(code.clone());
        last_chip = format!("live-region-chip-{i}");
        top = top.child(chip(region_name(code)).key(last_chip.clone()).tv().tv_inner_ring().on_press(move |s: &mut State, tx: &mut Tx| {
            s.live.group = group.clone();
            s.live.filter();
            s.live.in_guide = true; report_desktop_header_scroll(s, 0.0);
            tx.instant();
            tx.scroll_to_y(GRID, 0.0);
        }));
    }
    // TV only: scope the chips row so Left/Right stay in it and Down enters the first shelf.
    // The scope alone still falls out at the row ends — Right on the last chip
    // teleported to an unrelated nav tab (round3 R3-05) — so, as on carousel strips
    // (components.rs `carousel_at_impl`), consume Left/Right at the end chips here:
    // ancestor dispatch delivers the key from the focused chip before directional
    // focus runs, and every non-edge key declines and falls through normally.
    if super::on_tv() {
        let first_chip = "live-guide-chip".to_string();
        top = top.directional_focus().on_key(move |_: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift || ev.mods.logo { return false; }
            let Some(f) = tx.focused() else { return false; };
            (matches!(ev.key, rune::Key::Left) && f == first_chip.as_str())
                || (matches!(ev.key, rune::Key::Right) && f == last_chip.as_str())
        });
    }
    page = page.child(top);
    if let Some(e) = g.error {
        page = page.child(label(e, 13.0, 500.0, white(0.8)).wrap().max_w((w - inset - 16.0).max(120.0)).pl(inset));
    }
    if g.data.channels.is_empty() {
        return page.child(message(if g.pending { "Loading channels…" } else if g.error.is_some() { "Couldn’t load channels. Retrying…" } else if !g.loaded { "Waiting for channels…" } else { "No channels yet. Check your playlists in Settings." }));
    }
    let live = &g.live_spots;
    let soon = &g.soon_spots;
    let favourites = &g.my_tv_rows;
    if g.data.stale {
        page = page.child(label("Showing the last downloaded channels while the list refreshes.", 13.0, 400.0, c(DIM)).wrap().max_w((w - inset - 16.0).max(120.0)).pl(inset));
    }
    if g.data.guide_loading {
        page = page.child(label("Loading programme guide. Channels are ready to watch.", 13.0, 400.0, c(DIM)).wrap().max_w((w - inset - 16.0).max(120.0)).pl(inset));
    }
    let width = (w - inset - 16.0).clamp(220.0, 1100.0);
    // The hero: the first live game, else whatever is on your first saved channel.
    let lead = live.first().cloned()
        .or_else(|| favourites.iter().find_map(|&ci| g.on_now(ci).map(|prog| Spot { ci, prog: prog.clone(), more: 0 })));
    if let Some(lead) = &lead {
        // Actual clearances from the hero box to each window edge (the width clamp
        // above can make the right margin differ from the nominal 16pt).
        page = page.child(el().pl(inset).child(hero_card(s, lead, width, inset, w - inset - width)));
    }
    let rest: Vec<El> = live.iter().skip(1).enumerate().map(|(n, o)| event_card(s, o, n, "line-live-now")).collect();
    if !rest.is_empty() {
        page = page.child(shelf("Live sport now", Some(format!("{} on", live.len())), "line-live-now", rest, s));
    }
    let tiles: Vec<El> = favourites.iter().take(40).enumerate().map(|(n, &ci)| channel_tile(s, ci, n)).collect();
    if tiles.is_empty() {
        page = page.child(col().key("line-mytv").gap(6.0).pl(inset).pt(10.0).child(section_title("My TV"))
            .child(label("Star channels in the guide to keep them here.", 14.0, 400.0, c(DIM)).wrap().max_w((w - inset - 16.0).max(120.0))));
    } else {
        page = page.child(shelf("My TV", None, "line-mytv", tiles, s));
    }
    let next: Vec<El> = soon.iter().enumerate().map(|(n, o)| event_card(s, o, n, "line-live-soon")).collect();
    if !next.is_empty() {
        page = page.child(shelf("Coming up in sport", None, "line-live-soon", next, s));
    }
    // Provider-named event slots remain playable when their XMLTV schedule is absent.
    let slots: Vec<El> = g.slot_rows.iter().copied().filter(|&ci| g.on_now(ci).is_none())
        .take(16).map(|ci| channel_tile(s, ci, ci)).collect();
    if !slots.is_empty() { page = page.child(shelf("Event streams", None, "line-slots", slots, s)); }
    // Dedicated channels are useful even when the guide has no event listing.
    let sports: Vec<El> = g.browse.iter().find(|(g, _)| *g == Genre::Sports).into_iter()
        .flat_map(|(_, rows)| rows.iter().copied())
        .filter(|&ci| !g.data.channels[ci].event_slot)
        .take(16).map(|ci| channel_tile(s, ci, ci)).collect();
    if !sports.is_empty() { page = page.child(shelf("Sports channels", None, "line-sports", sports, s)); }

    // The Compose Live TV home uses genre cards; the provider's hundreds of raw categories
    // stay accessible in the guide's virtualized category picker.
    let mut browse = row().gap(12.0).pl(inset).pr(16.0).flex_wrap();
    for (genre, rows) in &g.browse {
        if rows.is_empty() { continue; }
        let group = if *genre == Genre::Sports { Group::Sports } else { Group::Genre(*genre) };
        let mut logos = row().gap(8.0);
        for &ci in rows.iter().take(3) { logos = logos.child(logo(s, &g.data.channels[ci], 38.0)); }
        let card = col().w(210.0).h(120.0).px(14.0).py(12.0).gap(6.0).radius(12.0)
            .fill(white(0.09)).hover_fill(white(0.17)).cursor(Cursor::Pointer)
            .child(label(genre.label(), 16.0, 700.0, Color::WHITE))
            .child(label(format!("{} channels", rows.len()), 12.0, 500.0, white(0.65)))
            .child(logos)
            .tv().on_press(move |s: &mut State, tx: &mut Tx| {
                s.live.group = group.clone();
                s.live.filter();
                s.live.in_guide = true; report_desktop_header_scroll(s, 0.0);
                tx.instant();
                tx.scroll_to_y(GRID, 0.0);
            });
        browse = browse.child(card);
    }
    page.child(col().gap(10.0).pt(10.0).child(section_title("Browse").pl(inset)).child(browse))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_card_growth_cap_bounds_the_280pt_card() {
        // `event_card`'s fixed 280pt width in the 12pt-gap TV strip: uncapped steps past
        // 8% paint over the neighbouring card (15% = 21pt/side), so the fixed-rail cap
        // must land below the 10% step with the grown edge a hairline short of the gap.
        let cap = crate::ui::tv_metrics::fixed_rail_grow_cap(280.0);
        assert!(cap < 1.10 && cap < 1.08, "280pt event card must cap below the 10% step: {cap}");
        let overhang = 280.0 * (cap - 1.0) * 0.5;
        let usable = crate::ui::tv_metrics::CARD_GAP - crate::ui::tv_metrics::CARD_GROW_EDGE_MARGIN;
        assert!((overhang - usable).abs() < 0.01);
        assert!(280.0 * 0.15 * 0.5 > crate::ui::tv_metrics::CARD_GAP);
    }

    #[test]
    fn event_card_inner_ring_never_reaches_the_neighbour() {
        // At the paint cap the grown edge stops CARD_GROW_EDGE_MARGIN short of the
        // neighbour. The old outside ring reached a further gap+width past the paint
        // edge — 11pt of paint + 3.5pt of ring in a 12pt gap painted 2.5pt over the
        // neighbour's art. The inner ring's outer edge is flush with the card edge
        // (offset -width + width == 0), so it reaches nothing into the gap.
        let cap = crate::ui::tv_metrics::fixed_rail_grow_cap(280.0);
        let overhang = 280.0 * (cap - 1.0) * 0.5;
        let outside = TV_FOCUS_RING_GAP + TV_FOCUS_RING_W;
        assert!(overhang + outside > crate::ui::tv_metrics::CARD_GAP, "outside ring would overlap");
        let inner_outside = -TV_FOCUS_RING_W + TV_FOCUS_RING_W;
        assert_eq!(inner_outside, 0.0);
        assert!(overhang + inner_outside <= crate::ui::tv_metrics::CARD_GAP);
        let clearance = crate::ui::tv_metrics::CARD_GAP - overhang - inner_outside;
        assert!((clearance - crate::ui::tv_metrics::CARD_GROW_EDGE_MARGIN).abs() < 0.01);
    }

    #[test]
    fn hero_grow_cap_keeps_paint_and_ring_inside_the_tighter_margin() {
        let ring = TV_FOCUS_RING_GAP + TV_FOCUS_RING_W;
        // TV hero geometry: 902pt card, 42pt left inset, 16pt right margin. The cap
        // must bind below even the default 8% step and land the ring's outer edge
        // exactly on the right window edge — grown overhang + ring == 16pt.
        let cap = hero_grow_cap(902.0, 42.0, 16.0);
        assert!(cap < 1.08, "TV hero cap must bind below the default step: {cap}");
        let overhang_plus_ring = 902.0 * (cap - 1.0) * 0.5 + ring;
        assert!((overhang_plus_ring - 16.0).abs() < 0.01);
        // The left side binds symmetrically when it is the tighter margin.
        let cap = hero_grow_cap(900.0, 10.0, 100.0);
        assert!((900.0 * (cap - 1.0) * 0.5 + ring - 10.0).abs() < 0.01);
        // Roomy margins never bind against the widest (15%) setting.
        assert!(hero_grow_cap(400.0, 200.0, 200.0) > 1.15);
        // Degenerate geometry caps at no growth, never below 1.
        assert_eq!(hero_grow_cap(0.0, 42.0, 16.0), 1.0);
        assert_eq!(hero_grow_cap(900.0, 2.0, 100.0), 1.0, "clearance inside the ring alone");
    }
}
