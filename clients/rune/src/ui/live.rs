//! One horizontal offset for the ruler and every channel, with a frozen station column.
use super::*;
use serde::Deserialize;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MIN: i64 = 60_000;
const DAY: i64 = 1440 * MIN;
const ROW: f32 = 72.0;
const TILE: f32 = 210.0;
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
}

#[derive(Default, Deserialize)]
struct Window {
    channels: Vec<Channel>,
    schedules: Vec<Vec<(i64, i64, String)>>,
    from: i64,
    until: i64,
}

#[derive(Default, Clone, PartialEq)]
enum Group {
    #[default]
    All,
    Favourites,
    Sports,
    Category(String),
}

impl Group {
    fn title(&self) -> &str {
        match self {
            Self::All => "All channels",
            Self::Favourites => "Favourites",
            Self::Sports => "Sports & events",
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
    (t as f64 / MIN as f64) as f32 * SCALE
}
fn millis(x: f32) -> i64 {
    (x / SCALE * MIN as f32) as i64
}

const SPORT_WORDS: [&str; 18] = [
    "SPORT", "PPV", "EVENT", "ESPN", "NFL", "NBA", "NHL", "MLB", "SOCCER", "FOOTBALL", "CRICKET", "RACING", "UFC",
    "BOXING", "TENNIS", "GOLF", "FORMULA 1", "F1 TV",
];

fn is_sport(c: &Channel) -> bool {
    let text = format!("{} {}", c.category, c.name).to_uppercase();
    SPORT_WORDS.iter().any(|k| text.contains(*k))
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
    fn set_groups(&mut self, names: std::collections::BTreeSet<String>) {
        self.groups = vec![Group::All, Group::Favourites, Group::Sports];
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
        !self.hidden.contains(&self.data.channels[ci].category)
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
                if self.hidden.contains(&c.category) {
                    return None;
                }
                let keep = match &self.group {
                    Group::All => true,
                    Group::Favourites => c.favourite,
                    Group::Sports => is_sport(c),
                    Group::Category(name) => c.category == *name,
                };
                keep.then_some(i)
            })
            .collect();
    }

    pub(crate) fn close_picker(&mut self) -> bool {
        self.picker.take().is_some()
    }

    fn station(&self, row: usize) -> Option<&Channel> {
        self.data.channels.get(*self.rows.get(row)?)
    }
}

impl State {
    pub(crate) fn poll_live(&mut self, tx: &mut Tx) -> bool {
        let hidden = if self.prefs.hidden_unlocked { Vec::new() } else { self.prefs.hidden.clone() };
        if self.live.hidden != hidden {
            self.live.hidden = hidden;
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
                        Ok(data) => {
                            g.error = None;
                            if !data.channels.is_empty() {
                                g.refresh = s.clock + 60.0;
                            }
                            let names = data
                                .channels
                                .iter()
                                .map(|c| c.category.clone())
                                .collect::<std::collections::BTreeSet<_>>();
                            g.set_groups(names);
                            g.data = data;
                            g.filter();
                        }
                        Err(_) => g.error = Some("Couldn’t refresh the guide. Retrying…"),
                    }
                    tx.instant();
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
    el().h(36.0)
        .radius(18.0)
        .px(14.0)
        .center()
        .fill(white(0.10))
        .hover_fill(white(0.19))
        .cursor(Cursor::Pointer)
        .child(label(title, 14.0, 600.0, Color::WHITE).truncate())
}

fn select_group(s: &mut State, i: usize, tx: &mut Tx) {
    let Some(group) = s.live.groups.get(i) else { return };
    s.live.group = group.clone();
    s.live.filter();
    s.live.close_picker();
    tx.scroll_to_y(GRID, 0.0);
    tx.instant();
}

fn picker(g: &Guide, h: f32) -> El {
    let group = g.picker == Some(Picker::Group);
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
                el().w_full()
                    .h(38.0)
                    .px(10.0)
                    .radius(8.0)
                    .justify_center()
                    .hover_fill(white(0.12))
                    .cursor(Cursor::Pointer)
                    .child(label(name, 14.0, 500.0, Color::WHITE).truncate())
                    .tv().on_press(move |s: &mut State, tx: &mut Tx| {
                        if group {
                            select_group(s, i, tx);
                        } else {
                            s.live.close_picker();
                            tx.scroll_to_x(GRID, px(i as i64 * DAY));
                        }
                    })
            },
        );
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(el().w_full().h_full().on_press(|s: &mut State| {
            s.live.close_picker();
        }))
        .child(
            col()
                .key(if group { "live-groups" } else { "live-days" })
                .absolute(0.0, if group { 44.0 } else { 90.0 })
                .w(if group { 330.0 } else { 180.0 })
                .h((count as f32 * 38.0 + 16.0).min(h - 108.0))
                .px(8.0)
                .py(8.0)
                .fill(c(0x29292B))
                .border(1.0, white(0.18))
                .radius(15.0)
                .scroll(ScrollSpec::default())
                .child(list),
        )
}

fn station_row(s: &State, i: usize, width: f32) -> El {
    let g = &s.live;
    let Some(ch) = g.station(i) else { return el().h(ROW) };
    let schedule = ch.schedule.and_then(|id| g.data.schedules.get(id));
    let mut details = ch.name.clone();
    if let Some(list) = schedule {
        for (start, stop, title) in list.iter().filter(|p| p.1 > g.now).take(2) {
            let when = if *start <= g.now { "Now".to_owned() } else { time(*start) };
            details.push_str(&format!("\n{when}  {title}  ·  until {}", time(*stop)));
        }
    }
    let mut station = row()
        .w(TILE - 40.0)
        .h(ROW - 6.0)
        .items_center()
        .gap(8.0)
        .pl(10.0)
        .cursor(Cursor::Pointer)
        .help(details)
        .tv().on_press(move |s: &mut State| s.tune(i));
    if let Some(img) = ch.logo.as_ref().and_then(|url| s.images.get(&s.handle, url)) {
        station = station.child(el().size(38.0, 38.0).pixels_fit(img.pixels(), SurfaceFit::Fit));
    }
    let station = station.child(
        label(&ch.name, 13.0, 600.0, Color::WHITE)
            .wrap()
            .max_lines(2)
            .grow(1.0)
            .shrink(),
    );
    let star = el()
        .size(34.0, ROW - 6.0)
        .center()
        .cursor(Cursor::Pointer)
        .help("Toggle favourite")
        .child(label(
            if ch.favourite { "★" } else { "☆" },
            19.0,
            500.0,
            white(if ch.favourite { 1.0 } else { 0.55 }),
        ))
        .tv().on_press(move |s: &mut State| s.favourite(i));
    let tile = row()
        .size(TILE - 6.0, ROW - 6.0)
        .radius(11.0)
        .fill(white(0.09))
        .hover_fill(white(0.16))
        .child(station)
        .child(star);
    let left = g.left();
    let end = left + millis(width - TILE);
    let mut line = el().size(width - TILE, ROW).clip_rounded(0.0);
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
                .size((w - 5.0).max(1.0), ROW - 6.0)
                .radius(10.0)
                .fill(white(if current { 0.17 } else { 0.075 }))
                .help(&format!("{title} · {info}"));
            if w > 26.0 {
                block = block
                    .px(10.0)
                    .justify_center()
                    .gap(4.0)
                    .child(label(title, 14.0, 600.0, Color::WHITE).truncate())
                    .child(label(info, 12.0, 400.0, white(0.68)).truncate());
            }
            if current {
                block = block
                    .cursor(Cursor::Pointer)
                    .hover_fill(white(0.26))
                    .border(1.0, white(0.33))
                    .tv().on_press(move |s: &mut State| s.tune(i));
            }
            line = line.child(block);
        }
    }
    if !filled {
        let status = if left < g.data.from || end > g.data.until {
            "Loading guide…"
        } else {
            "No guide data"
        };
        line = line.child(
            row()
                .w_full()
                .h(ROW - 6.0)
                .radius(10.0)
                .fill(white(0.045))
                .hover_fill(white(0.12))
                .items_center()
                .px(14.0)
                .gap(12.0)
                .cursor(Cursor::Pointer)
                .help("Watch live")
                .tv().on_press(move |s: &mut State| s.tune(i))
                .child(label(&ch.name, 14.0, 500.0, white(0.85)).truncate().shrink())
                .child(label(status, 12.0, 400.0, white(0.5))),
        );
    }
    row().h(ROW).pl(g.x.max(0.0)).gap(6.0).child(tile).child(line)
}

fn guide_page(s: &State, w: f32, h: f32) -> El {
    let g = &s.live;
    let width = (w - page_start() - 44.0).max(300.0);
    let height = (h - super::header() - 26.0).max(230.0);
    let span = millis(width - TILE);
    let left = g.left();
    let mut controls = row()
        .w_full()
        .h(42.0)
        .gap(8.0)
        .items_center()
        .child(chip("‹  Live TV").tv().on_press(|s: &mut State, tx: &mut Tx| {
            s.live.in_guide = false;
            s.live.close_picker();
            tx.scroll_to_y("page", 0.0);
        }))
        .child(
            chip(&format!("{}  ▾", g.group.title()))
                .max_w(218.0)
                .tv().on_press(|s: &mut State| s.live.picker = Some(Picker::Group)),
        )
        .child(
            label(format!("{} channels", g.rows.len()), 13.0, 500.0, white(0.65))
                .shrink()
                .truncate(),
        )
        .child(el().grow(1.0));
    if width >= 780.0 {
        controls = controls.child(label("Guide", 14.0, 600.0, white(0.8)).pr(10.0));
    }
    for (name, delta) in [("‹", -span), ("Now", 0), ("›", span)] {
        controls = controls.child(chip(name).tv().on_press(move |s: &mut State, tx: &mut Tx| {
            let x = if delta == 0 {
                px((now() - s.live.origin).div_euclid(30 * MIN) * 30 * MIN)
            } else {
                s.live.x + px(delta)
            };
            tx.scroll_to_x(GRID, x.max(0.0));
        }));
    }
    let mut ruler = el().size(width - TILE, 46.0).clip_rounded(0.0);
    let first = left - left.rem_euclid(30 * MIN);
    for n in 0..=(span / (30 * MIN) + 1) {
        let t = first + n * 30 * MIN;
        ruler = ruler.child(label(time(t), 13.0, 500.0, white(0.74)).absolute(px(t - left), 14.0));
    }
    let days = (left - g.now.div_euclid(MIN) * MIN + local(g.now) * MIN)
        .div_euclid(DAY)
        .max(0);
    let header = row()
        .h(46.0)
        .items_center()
        .child(
            el().w(TILE)
                .child(chip(&format!("{}  ▾", day(days))).tv().on_press(|s: &mut State| s.live.picker = Some(Picker::Day))),
        )
        .child(ruler);
    let mut root = col()
        .absolute(page_start() + 22.0, super::header() + 8.0)
        .size(width, height)
        .child(controls)
        .child(header);
    if let Some(e) = g.error {
        root = root.child(label(e, 13.0, 500.0, white(0.8)).h(24.0));
    }
    if g.rows.is_empty() {
        root = root.child(message(if g.pending {
            "Loading channels…"
        } else if g.group == Group::Favourites {
            "Star a channel to add it here."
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
                ROW,
                |s: &State, i| Cow::Owned(s.live.station(i).map(|c| c.key.clone()).unwrap_or_default()),
                move |s: &State, i| station_row(s, i, width),
            )
            .virtual_rows_version(g.version);
        root = root.child(
            col()
                .key(GRID)
                .w_full()
                .h(height - 88.0 - if g.error.is_some() { 24.0 } else { 0.0 })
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
        );
        let x = px(g.now - left);
        if x >= 0.0 && x < width - TILE {
            root = root.child(el().pin(Some(TILE + x), Some(84.0), None, Some(0.0)).w(2.0).fill(white(0.78)));
        }
    }
    if g.picker.is_some() {
        root = root.child(picker(g, height));
    }
    root
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    if s.live.in_guide { guide_page(s, w, h) } else { home(s, w, h) }
}

/// One thing to watch on the home: a channel and the programme on it (or about to be).
struct Spot<'a> {
    ci: usize,
    prog: &'a (i64, i64, String),
    more: usize,
}

/// Events on sports channels, one card per event (the same game on three channels is one card, "+2 channels").
fn sport_spots(g: &Guide, live: bool) -> Vec<Spot<'_>> {
    let horizon = g.now + 8 * 60 * MIN;
    let mut out: Vec<Spot> = Vec::new();
    for (ci, c) in g.data.channels.iter().enumerate() {
        if !is_sport(c) || !g.shown(ci) {
            continue;
        }
        let pick = if live {
            g.on_now(ci)
        } else {
            g.schedule(ci).iter().find(|p| p.0 > g.now && p.0 <= horizon && is_event(&p.2))
        };
        let Some(prog) = pick.filter(|p| is_event(&p.2)) else { continue };
        match out.iter_mut().find(|o| o.prog.2.eq_ignore_ascii_case(&prog.2)) {
            Some(o) => o.more += 1,
            None => out.push(Spot { ci, prog, more: 0 }),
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

/// The large card for the first live event (or a favourite channel when no game is on).
fn hero_card(s: &State, spot: &Spot, w: f32) -> El {
    let g = &s.live;
    let ch = &g.data.channels[spot.ci];
    let h = (w * 0.42).clamp(170.0, 360.0);
    let big = w >= 560.0;
    let ci = spot.ci;
    let mut facts = format!("{}  ·  {}", ch.name, when(g, spot.prog));
    if spot.more > 0 {
        facts.push_str(&format!("  ·  +{} channel{}", spot.more, if spot.more == 1 { "" } else { "s" }));
    }
    let text = col().gap(8.0).max_w(w - 48.0 - if big { 150.0 } else { 0.0 })
        .child(row().h(22.0).px(8.0).radius(5.0).items_center().fill(c(0xD3242C)).child(label("LIVE", 12.0, 800.0, Color::WHITE)))
        .child(label(spot.prog.2.clone(), if big { 30.0 } else { 22.0 }, 800.0, Color::WHITE).wrap().max_lines(2))
        .child(label(facts, 13.0, 500.0, white(0.82)).truncate())
        .child(progress(g, spot.prog, 160.0))
        .child(row().pt(6.0).child(super::pill("Watch", &icons::PLAY, true)));
    let mut card = el().key("live-hero").w(w).h(h).radius(16.0).clip_rounded(16.0).fill(c(tint(&spot.prog.2)))
        .cursor(Cursor::Pointer).hover_scale(1.01)
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).gradient(black(0.05), black(0.7)))
        .child(text.pin(Some(24.0), None, None, Some(22.0)));
    if big {
        card = card.child(col().pin(None, Some(0.0), Some(28.0), Some(0.0)).justify_center().child(logo(s, ch, 120.0)));
    }
    card.tv().on_press(move |s: &mut State| watch(s, ci))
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
        .child(label(when(g, spot.prog), 12.0, 600.0, if live { c(0xFF8A8F) } else { white(0.75) }).truncate())
        .child(label(sub, 12.0, 500.0, white(0.65)).truncate());
    if live {
        body = body.child(progress(g, spot.prog, W - 24.0));
    }
    el().key(format!("{line}-{n}")).w(W).h(W * 9.0 / 16.0).radius(12.0).clip_rounded(12.0).fill(c(tint(&spot.prog.2)))
        .cursor(Cursor::Pointer).hover_scale(1.03)
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).gradient(black(0.0), black(0.75)))
        .child(logo(s, ch, 34.0).pin(None, Some(10.0), Some(10.0), None))
        .child(body)
        .tv().on_press(move |s: &mut State| watch(s, ci))
}

/// A saved channel: its logo, name and what's on, as the Compose app's My TV tiles.
fn channel_tile(s: &State, ci: usize, n: usize) -> El {
    const W: f32 = 230.0;
    let g = &s.live;
    let ch = &g.data.channels[ci];
    let now = g.on_now(ci);
    let mut info = col().gap(3.0).grow(1.0).shrink()
        .child(label(ch.name.clone(), 14.0, 700.0, Color::WHITE).truncate())
        .child(label(now.map(|p| p.2.clone()).unwrap_or_else(|| "Watch live".into()), 12.0, 500.0, white(0.72)).truncate());
    if let Some(p) = now {
        info = info.child(progress(g, p, W - 90.0));
    }
    row().key(format!("mytv-{n}")).w(W).h(76.0).px(12.0).gap(10.0).radius(12.0).items_center().fill(white(0.09))
        .hover_fill(white(0.17)).cursor(Cursor::Pointer)
        .child(logo(s, ch, 44.0)).child(info)
        .tv().on_press(move |s: &mut State| watch(s, ci))
}

fn shelf(title: &str, sub: Option<String>, key: &str, cards: Vec<El>, s: &State) -> El {
    let mut head = row().gap(10.0).items_center().pl(page_start() + 16.0).pt(10.0).child(section_title(title));
    if let Some(sub) = sub {
        head = head.child(label(sub, 13.0, 500.0, c(DIM)));
    }
    col().key(key.to_string()).w_full().gap(10.0).child(head).child(carousel(s, format!("{key}-row"), cards))
}

fn home(s: &State, w: f32, _h: f32) -> El {
    let g = &s.live;
    let inset = page_start() + 16.0;
    let mut page = col().key("page").w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).pt(super::header() + 8.0).pb(48.0).gap(14.0);
    let mut top = row().gap(8.0).items_center().pl(inset).flex_wrap()
        .child(chip("Guide").tv().on_press(|s: &mut State, tx: &mut Tx| {
            s.live.in_guide = true;
            tx.scroll_to_y(GRID, 0.0);
        }));
    for (name, group) in [("Sports guide", Group::Sports), ("Favourites guide", Group::Favourites)] {
        top = top.child(chip(name).tv().on_press(move |s: &mut State, tx: &mut Tx| {
            s.live.group = group.clone();
            s.live.filter();
            s.live.in_guide = true;
            tx.scroll_to_y(GRID, 0.0);
        }));
    }
    page = page.child(top);
    if let Some(e) = g.error {
        page = page.child(label(e, 13.0, 500.0, white(0.8)).pl(inset));
    }
    if g.data.channels.is_empty() {
        return page.child(message(if g.pending || g.error.is_none() { "Loading channels…" } else { "No channels yet. Checking for updates…" }));
    }
    let live = sport_spots(g, true);
    let soon = sport_spots(g, false);
    let favourites: Vec<usize> = g.data.channels.iter().enumerate().filter(|(i, c)| c.favourite && g.shown(*i)).map(|(i, _)| i).collect();
    let width = (w - inset - 16.0).min(1100.0);
    // The hero: the first live game, else whatever is on your first saved channel.
    let lead = live.first().map(|o| Spot { ci: o.ci, prog: o.prog, more: o.more })
        .or_else(|| favourites.iter().find_map(|&ci| g.on_now(ci).map(|prog| Spot { ci, prog, more: 0 })));
    if let Some(lead) = &lead {
        page = page.child(el().pl(inset).child(hero_card(s, lead, width)));
    }
    let rest: Vec<El> = live.iter().skip(1).enumerate().map(|(n, o)| event_card(s, o, n, "line-live-now")).collect();
    if !rest.is_empty() {
        page = page.child(shelf("Live sport now", Some(format!("{} on", live.len())), "line-live-now", rest, s));
    } else if live.is_empty() {
        page = page.child(label("No games on right now.", 14.0, 400.0, c(DIM)).pl(inset));
    }
    let tiles: Vec<El> = favourites.iter().enumerate().map(|(n, &ci)| channel_tile(s, ci, n)).collect();
    if tiles.is_empty() {
        page = page.child(col().key("line-mytv").gap(6.0).pl(inset).pt(10.0).child(section_title("My TV"))
            .child(label("Star channels in the guide to keep them here.", 14.0, 400.0, c(DIM))));
    } else {
        page = page.child(shelf("My TV", None, "line-mytv", tiles, s));
    }
    let next: Vec<El> = soon.iter().enumerate().map(|(n, o)| event_card(s, o, n, "line-live-soon")).collect();
    if !next.is_empty() {
        page = page.child(shelf("Coming up in sport", None, "line-live-soon", next, s));
    }
    // Browse: every group of the guide, as the Compose app's genres.
    let mut browse = row().gap(8.0).pl(inset).pr(16.0).flex_wrap();
    for (i, group) in g.groups.iter().enumerate() {
        browse = browse.child(chip(group.title()).tv().on_press(move |s: &mut State, tx: &mut Tx| {
            select_group(s, i, tx);
            s.live.in_guide = true;
        }));
    }
    page.child(col().gap(10.0).pt(10.0).child(section_title("Browse").pl(inset)).child(browse))
}
