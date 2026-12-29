//! What is on, and where: the guide's programmes, the sports schedules and the provider's event slots joined into
//! one list of [`Listing`]s, each with every [`Way`] to watch it. A game and an ordinary programme are the same
//! kind of thing here; a game only has more evidence to go by.

use super::channels::{Channels, EventSlot, LiveChannel};
use super::classify::Genre;
use super::events::{
    slot_day, slot_names, slot_title, sport_by_key, title_words, two_sided, Shape, SlotState, SportEvent, Wanted, DAY, HOUR, MINUTE,
};
use super::{names, rx};
use crate::matching::fold_superscripts;
use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// How we know a stream shows something. Strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Evidence {
    /// The provider's own event slot names it.
    Slot,
    /// The guide lists it on the channel at that time.
    Guide,
    /// The schedule names the network, and we have the channel.
    Broadcaster,
    /// The series' own channel (Sky Sports F1).
    Dedicated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum When {
    Now,
    Later,
    Replay,
}

/// One way to watch a listing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Way {
    pub title: String,
    pub region: String,
    pub logo: Option<String>,
    pub evidence: Evidence,
    pub when: When,
    /// The streams to try, best first.
    pub copies: Vec<String>,
    /// The sharpest of them ([`names::Normalized::quality`]).
    pub quality: u32,
    /// The countries they are from. A provider's groups that aren't countries ("4K") say nothing.
    pub regions: Vec<String>,
    /// For an American network, its local stations (name, best stream): which one is the viewer's to say.
    pub stations: Vec<(String, String)>,
}

/// A race series' own camera or feed, to watch beside a session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SideFeed {
    pub name: String,
    /// A driver's own camera, named for them.
    pub driver: bool,
    pub copy: String,
}

/// Something on TV now or soon.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Listing {
    pub id: String,
    pub title: String,
    /// The [`super::events::SPORTS`] key, for sport.
    pub sport: Option<String>,
    pub genre: Genre,
    /// Missing for a slot whose event no schedule lists.
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub on: bool,
    pub finished: bool,
    /// The scheduled event, when a schedule lists it.
    pub event: Option<SportEvent>,
    /// Strongest evidence first. An event with none is still listed: it is on, just not on these channels.
    pub ways: Vec<Way>,
    /// The networks the schedule says show it that none of the ways is.
    pub elsewhere: Vec<String>,
}

/// Ways listed for one thing: past this they are more of the same.
const WAYS: usize = 8;

/// A programme on one channel.
struct Airing<'a> {
    channel: &'a LiveChannel,
    title: &'a str,
    /// [`title_words`], for programmes that may be a game.
    words: String,
    sport: Option<&'static str>,
    start: i64,
    end: i64,
    /// Highlights, previews, magazine shows: about a sport, not one being played.
    replay: bool,
    matchup: bool,
}

/// What a programme's title says, worked out once per title.
#[derive(Clone, Copy, Default)]
struct Title {
    sport: Option<&'static str>,
    matchup: bool,
    replay: bool,
    filler: bool,
}

/// What guides' titles say, kept from one search to the next: a guide repeats tens of thousands of them, and reading
/// one takes a dozen patterns.
#[derive(Default)]
pub struct Titles(HashMap<u64, Title>);

impl Titles {
    /// Past this many, most are of days gone by.
    const MOST: usize = 150_000;

    fn read(&mut self, title: &str) -> Title {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        title.hash(&mut h);
        *self.0.entry(h.finish()).or_insert_with(|| read_title(title))
    }
}

/// A programme in a guide: start, end, title.
/// Start, end and title. A title is on many channels, many times over, so each is kept once.
pub type Programme = (i64, i64, std::sync::Arc<str>);

pub struct Finder<'a> {
    channels: &'a Channels,
    /// Those with something to match.
    slots: Vec<&'a EventSlot>,
    airings: Vec<Airing<'a>>,
    by_key: HashMap<String, Vec<&'a LiveChannel>>,
    regions: &'a [String],
    now: i64,
    services: std::cell::RefCell<HashMap<String, std::rc::Rc<HashSet<String>>>>,
}

impl<'a> Finder<'a> {
    /// `titles` is best kept between searches. `guide` gives a guide id's programmes, in time order. `regions`: the ones the viewer picked, or none for all.
    pub fn new(
        channels: &'a Channels,
        guide: impl Fn(&str) -> Option<&'a [Programme]>,
        regions: &'a [String],
        now: i64,
        titles: &mut Titles,
    ) -> Self {
        if titles.0.len() > Titles::MOST {
            titles.0.clear();
        }
        let slots = channels.slots.iter().filter(|s| !s.words.is_empty()).collect();
        let mut by_key: HashMap<String, Vec<&LiveChannel>> = HashMap::new();
        for c in &channels.channels {
            by_key.entry(names::key(&names::clean(&c.name))).or_default().push(c);
            if c.key.contains(":call:") {
                by_key.entry(c.key.clone()).or_default().push(c);
            }
        }
        let mut airings = Vec::new();
        for channel in &channels.channels {
            // Several guides can list one channel: the first with anything on in the next day.
            let Some(list) = channel.guides.iter().filter_map(|g| guide(g)).find_map(|l| {
                let from = l.partition_point(|p| p.0 < now - 12 * HOUR);
                let day = &l[from..l.partition_point(|p| p.0 < now + DAY)];
                day.iter().any(|p| p.1 > now).then_some(day)
            }) else {
                continue;
            };
            for (start, end, title) in list.iter().filter(|p| p.1 > now) {
                let t = titles.read(title);
                let sporting = t.sport.is_some() || (t.matchup && channel.genre == Genre::Sports);
                // Later programmes are only of interest here when they may be a game; the guide page has the rest.
                if t.filler || (*start > now && !sporting && !t.matchup) {
                    continue;
                }
                airings.push(Airing {
                    channel,
                    title: title.trim(),
                    words: if t.matchup || t.sport.is_some() { title_words(title) } else { String::new() },
                    sport: t.sport,
                    start: *start,
                    end: *end,
                    replay: t.replay,
                    matchup: t.matchup,
                });
            }
        }
        Finder { channels, slots, airings, by_key, regions, now, services: Default::default() }
    }

    fn home(&self, region: &str) -> bool {
        self.regions.iter().any(|r| r == region)
    }

    /// Everything on now or coming up: [`Finder::sport`], and what the guide has on in the viewer's regions.
    pub fn listings(&self, events: &[SportEvent], followed: &[String]) -> Vec<Listing> {
        let mut taken = HashSet::new();
        let (mut out, used) = self.events(events, followed, &mut taken);
        out.extend(self.programmes(&taken));
        out.extend(self.loose_slots(followed, &used));
        out
    }

    /// The followed sports' events, then slots naming one that no schedule lists.
    pub fn sport(&self, events: &[SportEvent], followed: &[String]) -> Vec<Listing> {
        let (mut out, used) = self.events(events, followed, &mut HashSet::new());
        out.extend(self.loose_slots(followed, &used));
        out
    }

    /// The events, and the slots named for them. `taken`: the airings that are one of them.
    fn events(&self, events: &[SportEvent], followed: &[String], taken: &mut HashSet<usize>) -> (Vec<Listing>, HashSet<String>) {
        let mut used: HashSet<String> = HashSet::new();
        let mut out: Vec<Listing> = Vec::new();
        let dedicated: HashMap<&str, Vec<&LiveChannel>> = followed
            .iter()
            .filter(|s| sport_by_key(s).is_some_and(|s| matches!(s.shape, Shape::Meeting | Shape::Tournament)))
            .map(|s| (s.as_str(), self.sport_channels(s).into_iter().take(6).collect()))
            .collect();
        for event in events {
            let mut event = event.clone();
            event.settle(self.now);
            let mut ways = self.ways(&event, dedicated.get(event.sport.as_str()).map_or(&[], Vec::as_slice), taken);
            if event.minor && ways.is_empty() {
                continue;
            }
            used.extend(ways.iter().filter(|w| w.evidence == Evidence::Slot).flat_map(|w| w.copies.iter().cloned()));
            if event.finished || event.on(self.now) {
                // Still named for a game that is over, or as the next one when it has begun: not a way to watch it,
                // nor another one to come.
                let wanted = Wanted::new(&event);
                // A slot can keep a finished game's name, and its "LIVE", for hours. Without a date it's still that game,
                // which is long past being "about now".
                let now = if event.finished && event.start > self.now - 48 * HOUR { self.now.min(event.start + HOUR) } else { self.now };
                let old = self.slots.iter().filter(|s| slot_names(&s.name, &s.words, &event, &wanted, now, || names_sport(&event.sport, &s.name)).is_some());
                used.extend(old.map(|s| s.id.clone()));
            }
            let elsewhere = if event.finished { Vec::new() } else { self.elsewhere(&event, &ways) };
            ways.truncate(WAYS);
            out.push(Listing {
                id: event.id.clone(),
                title: event.title.clone(),
                sport: Some(event.sport.clone()),
                genre: Genre::Sports,
                start: Some(event.start),
                end: event.end,
                on: event.on(self.now),
                finished: event.finished,
                ways,
                elsewhere,
                event: Some(event),
            });
        }
        (out, used)
    }

    fn ways(&self, event: &SportEvent, dedicated: &[&'a LiveChannel], taken: &mut HashSet<usize>) -> Vec<Way> {
        let on = event.on(self.now);
        let when = if on { When::Now } else { When::Later };
        let wanted = Wanted::new(event);
        let tournament = event.shape() == Shape::Tournament;
        let meeting = tournament || event.shape() == Shape::Meeting;
        let mut ways: Vec<Way> = Vec::new();

        // The provider's event slots. One naming another session of the weekend is that session's.
        let session = session_of(event.session.as_deref().unwrap_or(&event.title));
        let mut named: Vec<_> = self
            .slots
            .iter()
            .filter_map(|slot| {
                let off = slot_names(&slot.name, &slot.words, event, &wanted, self.now, || names_sport(&event.sport, &slot.name))?;
                // Two sports have their Knights and Titans: "Rugby 12: Knights vs Titans" isn't the cricket.
                if slot.name.split_once(':').is_some_and(|(head, _)| names_another(head, &event.sport)) {
                    return None;
                }
                let other = session.is_some() && session_of(&slot.name).is_some_and(|s| Some(s) != session);
                let when = match slot.state {
                    // Only a slot that says so is a replay; one still naming a finished game is just out of date.
                    SlotState::Replay => When::Replay,
                    _ if event.finished => return None,
                    // "NEXT | …" while the event is on is a later broadcast: that slot has no picture yet.
                    SlotState::Upcoming if on => return None,
                    _ => when,
                };
                (!other).then_some((slot, off, when))
            })
            .collect();
        // A listing repeated daily ("Sri Lanka vs Pakistan") mustn't stand in for the right day's slot.
        let nearest = named.iter().map(|n| n.1).min().unwrap_or(0);
        // With one that says it's the women's, one that doesn't is the men's.
        let said = named.iter().any(|(slot, off, _)| *off == nearest && wanted.same_squad(&slot.words));
        named.retain(|(slot, ..)| !said || wanted.same_squad(&slot.words));
        for (slot, off, when) in named {
            if off == nearest {
                add(&mut ways, Way {
                    title: slot_family(slot, Some(&event.sport)),
                    region: slot.region.to_string(),
                    logo: slot.logo.clone(),
                    evidence: Evidence::Slot,
                    when,
                    copies: vec![slot.id.clone()],
                    quality: slot.quality,
                    regions: country(&slot.region),
                    stations: Vec::new(),
                });
            }
        }
        if !event.finished {
            // The guide: a programme naming both sides at the time. In a race weekend one session runs at a time,
            // so any live programme of the sport is it.
            let networks: Vec<String> = event
                .broadcasters
                .iter()
                .filter(|b| !b.contains('+'))
                .map(|b| names::words(b))
                .filter(|w| w.len() >= 5)
                .collect();
            let from = event.start - 30 * MINUTE;
            let to = event.end.unwrap_or(event.start + 4 * HOUR);
            for (i, a) in self.airings.iter().enumerate() {
                if a.replay || a.start >= to || a.end <= from {
                    continue;
                }
                let of_sport = a.sport == Some(event.sport.as_str());
                // "Live: NBA Basketball" on a local station of the network the schedule gives the game to.
                let network = || {
                    of_sport && !a.matchup && &*a.channel.region == "US" && (a.start - event.start).abs() <= 45 * MINUTE && {
                        let name = names::words(&a.channel.name);
                        networks.iter().any(|n| name.contains(n.as_str()))
                    }
                };
                // "BBL" on a channel, as the game starts: the league says which game by when it's on.
                let league = || of_sport && !a.matchup && (a.start - event.start).abs() <= 60 * MINUTE && wanted.is_league(&a.words);
                if !wanted.in_title(&a.words, of_sport) && league() {
                    // It may be, less surely than one that names the game.
                    taken.insert(i);
                    add(&mut ways, channel_way(a.channel, Evidence::Broadcaster, when));
                    continue;
                }
                if wanted.in_title(&a.words, of_sport) || (meeting && of_sport && (!tournament || (a.start <= self.now && self.now < a.end))) || network() {
                    taken.insert(i);
                    add(&mut ways, channel_way(a.channel, Evidence::Guide, when));
                }
            }
            // ESPN names American networks.
            for c in event.broadcasters.iter().flat_map(|b| self.broadcaster(b)) {
                add(&mut ways, channel_way(c, Evidence::Broadcaster, when));
            }
            // A series' own channel carries every session, before any slot is named for it. Only for race
            // weekends: a cricket channel carries only some of the series.
            for c in dedicated {
                add(&mut ways, channel_way(c, Evidence::Dedicated, when));
            }
        }
        // For a race weekend, a channel named for the series before a general one the guide lists: "Formula 1" on a
        // general channel is often a feature about it.
        for w in &mut ways {
            w.regions.sort_by_key(|r| self.regions.iter().position(|h| h == r).unwrap_or(usize::MAX));
        }
        let own = meeting.then(|| channel_words(&event.sport)).flatten();
        ways.sort_by_cached_key(|w| {
            (
                w.when == When::Replay,
                !own.is_some_and(|o| o.is_match(&w.title)),
                !self.home(&w.region),
                w.title == UNNAMED_SLOT, // "FloSports" before a plain "Event stream"
                w.evidence,
            )
        });
        ways
    }

    /// The services the provider has event slots of, folded as in [`Self::elsewhere`]: theirs are named for a game only
    /// in its last days, so one with nothing for it yet may still get it.
    fn services(&self, sport: &str) -> std::rc::Rc<HashSet<String>> {
        let mut known = self.services.borrow_mut();
        known.entry(sport.to_string()).or_insert_with(|| {
            let names = self.slots.iter().map(|s| slot_family(s, Some(sport)).to_lowercase().replace("league", ""));
            std::rc::Rc::new(names.map(|n| n.chars().filter(|c| c.is_alphanumeric() || *c == '+').collect()).collect())
        }).clone()
    }

    /// The schedule's networks the account has nothing for, as far as their names tell.
    fn elsewhere(&self, event: &SportEvent, ways: &[Way]) -> Vec<String> {
        // "NBA League Pass" is "NBA PASS" here.
        let fold = |n: &str| n.to_lowercase().replace("league", "").chars().filter(|c| c.is_alphanumeric() || *c == '+').collect::<String>();
        let have: Vec<String> = ways.iter().map(|w| fold(&w.title)).collect();
        let mut out: Vec<String> = Vec::new();
        for b in &event.broadcasters {
            // "DAZN SAS" is DAZN, with the Spurs' own commentary.
            let b = if b.starts_with("DAZN ") { "DAZN" } else { b.as_str() };
            // A team's own site or app isn't a channel.
            let known = b.contains(".com") || b.ends_with(" App") || have.contains(&fold(b)) || self.services(&event.sport).contains(&fold(b)) || self.broadcaster(b).next().is_some();
            if !known && !out.iter().any(|x| x == b) {
                out.push(b.to_string());
            }
        }
        out.truncate(6);
        out
    }

    /// The channels a schedule's network name means. Streaming services ("ESPN+") aren't channels.
    fn broadcaster(&self, name: &str) -> impl Iterator<Item = &'a LiveChannel> + '_ {
        let key = if name.contains('+') || name.to_lowercase().contains("streaming") { String::new() } else { names::key(name) };
        let mut keys = if key.len() < 2 { vec![] } else { vec![format!("{key}usa"), format!("{key}hd"), key] };
        // A local station ("KJZZ-TV") goes by its call sign.
        keys.extend(name.split('-').next().map(|call| format!("US:call:{call}")));
        // A network's game is on its local stations.
        let network = NETWORKS.iter().find(|n| name.eq_ignore_ascii_case(n)).copied();
        let locals = network.into_iter().flat_map(|n| self.channels.channels.iter().filter(move |c| network_of(c) == Some(n)));
        keys.into_iter()
            .flat_map(|k| self.by_key.get(&k).into_iter().flatten().copied())
            .filter(|c| &*c.region == "US")
            .chain(locals)
    }

    /// The guide's programmes no event took: on now in the viewer's regions, and later ones that look like a game.
    /// The same programme at the same time on several channels is one listing.
    fn programmes(&self, taken: &HashSet<usize>) -> Vec<Listing> {
        let mut at: HashMap<(String, i64), usize> = HashMap::new();
        let mut out: Vec<Listing> = Vec::new();
        for (i, a) in self.airings.iter().enumerate() {
            let on = a.start <= self.now;
            if taken.contains(&i) || (!self.regions.is_empty() && !self.home(&a.channel.region)) || (!on && a.replay) {
                continue;
            }
            let when = if on { When::Now } else { When::Later };
            let way = channel_way(a.channel, Evidence::Guide, when);
            let mut key = names::key(a.title);
            if key.is_empty() {
                key = a.title.to_lowercase();
            }
            // Guides disagree by a few minutes; either neighbouring quarter hour is the same showing.
            let slot = (a.start + 7 * MINUTE).div_euclid(15 * MINUTE);
            let same = [slot, slot - 1, slot + 1].iter().find_map(|s| at.get(&(key.clone(), *s)).copied());
            if let Some(l) = same {
                add(&mut out[l].ways, way);
                continue;
            }
            at.insert((key.clone(), slot), out.len());
            out.push(Listing {
                id: format!("tv:{key}:{slot}"),
                title: a.title.to_string(),
                sport: a.sport.map(str::to_string),
                genre: if a.sport.is_some() { Genre::Sports } else { a.channel.genre },
                start: Some(a.start),
                end: Some(a.end),
                on,
                finished: false,
                event: None,
                ways: vec![way],
                elsewhere: Vec::new(),
            });
        }
        for l in &mut out {
            l.ways.truncate(WAYS);
        }
        out
    }

    /// Slots naming a followed sport that no schedule lists (a T10 league). When they are on isn't known.
    fn loose_slots(&self, followed: &[String], used: &HashSet<String>) -> Vec<Listing> {
        let mut out: Vec<Listing> = Vec::new();
        for slot in &self.slots {
            if used.contains(&slot.id) || slot.state == SlotState::Replay {
                continue;
            }
            // It must name an event, not only the sport: "F1: A DRIVER" is an onboard camera, "NBA Today" a talk show.
            let Some(sport) = followed.iter().find(|s| {
                let Some(own) = channel_words(s) else { return false };
                let league = s.as_str() == "cricket" && cricket_leagues().is_match(&slot.name);
                if !league && (!own.is_match(&slot.name) || slot.words.contains(" f1 academy ")) {
                    return false;
                }
                league || eventish().is_match(&slot_tag().replace(&slot.name, ""))
            }) else {
                continue;
            };
            // A race series' calendar has every session, so one it doesn't list is an old race. A league's has every
            // game: only a slot naming two sides may be one it writes differently.
            match sport_by_key(sport).map(|s| s.shape) {
                Some(Shape::Meeting | Shape::Tournament) => continue,
                // With no schedule at all, only a slot that says it's for today: undated ones stay up for months.
                Some(Shape::Series) if sport != "cricket" => {
                    if slot_day(&slot.name, self.now.div_euclid(DAY)).is_none_or(|d| d * DAY > self.now) { continue; }
                }
                Some(Shape::League) if !two_sided(&slot_title(&slot.name)) => continue,
                _ => {}
            }
            // Out of date, or too far off. Its day ends well into the next one in another time zone.
            if let Some(day) = slot_day(&slot.name, self.now.div_euclid(DAY)) {
                if day * DAY + 36 * HOUR < self.now || day * DAY > self.now + 7 * DAY {
                    continue;
                }
            }
            let title = slot_title(&slot.name);
            let on = slot.state == SlotState::Live;
            let way = Way {
                title: slot_family(slot, Some(sport)),
                region: slot.region.to_string(),
                logo: slot.logo.clone(),
                evidence: Evidence::Slot,
                when: if on { When::Now } else { When::Later },
                copies: vec![slot.id.clone()],
                quality: slot.quality,
                regions: country(&slot.region),
                stations: Vec::new(),
            };
            // The provider copies one event into several regions' groups.
            let id = format!("slot:{sport}:{}", names::words(&title).trim().replace(' ', "-"));
            if let Some(l) = out.iter_mut().find(|l| l.id == id) {
                l.on |= on;
                add(&mut l.ways, way);
                continue;
            }
            out.push(Listing {
                id,
                title,
                sport: Some(sport.clone()),
                genre: Genre::Sports,
                start: None,
                end: None,
                on,
                finished: false,
                event: None,
                ways: vec![way],
                elsewhere: Vec::new(),
            });
        }
        out
    }

    /// A race series' cameras and feeds (each driver's, the pit lane), the drivers first and by name.
    pub fn side_feeds(&self, sport: &str) -> Vec<SideFeed> {
        let Some(own) = channel_words(sport) else { return Vec::new() };
        let channels = self.channels.channels.iter().filter_map(|c| Some((c.side_feed.as_deref()?, c.copies.first()?)));
        let slots = self.channels.slots.iter().map(|s| (s.name.as_str(), &s.id));
        let mut out: Vec<SideFeed> = Vec::new();
        for (name, copy) in channels.chain(slots).filter(|(n, _)| own.is_match(n) && side_feed(n)) {
            let driver = driver_name(name);
            let feed = SideFeed { driver: driver.is_some(), name: driver.unwrap_or_else(|| feed_name(name)), copy: copy.clone() };
            if !feed.name.is_empty() && !out.iter().any(|f| f.name == feed.name) {
                out.push(feed);
            }
        }
        out.sort_by(|a, b| (!a.driver, &a.name).cmp(&(!b.driver, &b.name)));
        out
    }

    /// The channels for one sport (F1 TV, Willow), the viewer's regions and known channels first.
    pub fn sport_channels(&self, sport: &str) -> Vec<&'a LiveChannel> {
        let Some(own) = channel_words(sport) else { return Vec::new() };
        let all: Vec<&LiveChannel> = self
            .channels
            .channels
            .iter()
            .filter(|c| {
                let theme = c.category.split_once('|').map_or(&*c.category, |(_, t)| t);
                (own.is_match(&c.name) || (own.is_match(theme) && !feed_category().is_match(theme)))
                    && !not_live().is_match(&c.name)
                    && c.side_feed.is_none()
            })
            .collect();
        // Other regions' unknown channels only when there is little else.
        let near: Vec<&LiveChannel> =
            all.iter().copied().filter(|c| c.identity.is_some() || self.home(&c.region)).collect();
        let mut pool = if near.len() >= 4 { near } else { all };
        // Numbered feeds ("League Pass 10") last.
        pool.sort_by_cached_key(|c| {
            (numbered().is_match(&c.name), !self.home(&c.region), c.identity.is_none(), c.name.clone())
        });
        pool
    }
}

/// A region as a list of countries: none for a group that isn't one.
fn country(region: &str) -> Vec<String> {
    if region.len() == 2 { vec![region.to_string()] } else { Vec::new() }
}

/// The American networks whose programmes go out on local stations.
const NETWORKS: &[&str] = &["TELEMUNDO", "UNIVISION", "ABC", "NBC", "CBS", "FOX", "CW", "PBS", "ION"];

/// The network a local station (one known by its call sign) belongs to, by any of the names it goes by.
pub(super) fn network_of(c: &LiveChannel) -> Option<&'static str> {
    if &*c.region != "US" {
        return None;
    }
    // "ABC 22 Burlington": a station by its number.
    if let Some(m) = numbered_station().captures(&c.name) {
        return NETWORKS.iter().find(|n| **n == &m[1]).copied();
    }
    if !c.key.contains(":call:") {
        return None;
    }
    let (name, theme) = (names::words(&c.name), names::words(&c.category));
    let in_words = |text: &str, n: &str| text.contains(&names::words(n));
    NETWORKS.iter().find(|n| in_words(&name, n)).or_else(|| NETWORKS.iter().find(|n| in_words(&theme, n))).copied()
}

rx!(numbered_station, r"^(ABC|NBC|CBS|FOX|CW|PBS) \d{1,2}\b");

/// A network's own logo (Wikimedia Commons, public domain): the provider has only its stations'.
fn network_logo(network: &str) -> Option<String> {
    let file = match network {
        "ABC" => "2/2f/ABC-2021-LOGO.svg/330px-ABC-2021-LOGO.svg.png",
        "NBC" => "3/3f/NBC_logo.svg/330px-NBC_logo.svg.png",
        "CBS" => "e/ee/CBS_logo_%282020%29.svg/330px-CBS_logo_%282020%29.svg.png",
        "FOX" => "c/c0/Fox_Broadcasting_Company_logo_%282019%29.svg/330px-Fox_Broadcasting_Company_logo_%282019%29.svg.png",
        "CW" => "b/b1/The_CW_2024.svg/330px-The_CW_2024.svg.png",
        "ION" => "2/28/Ion_logo.svg/330px-Ion_logo.svg.png",
        "TELEMUNDO" => "6/68/Telemundo_logo_2018.svg/330px-Telemundo_logo_2018.svg.png",
        "UNIVISION" => "a/af/Logo_Univision_2019.svg/330px-Logo_Univision_2019.svg.png",
        _ => return None,
    };
    Some(format!("https://thumb.wikimedia.org/wikipedia/commons/thumb/{file}"))
}

rx!(station, r"^(.+?),? [A-Z]{2} ([KW][A-Z]{2,3})\b");

/// "SALT LAKE CITY UT KJZZ IND 14 A3 PHILADELPHIA" → "KJZZ Salt Lake City".
fn station_name(name: &str) -> String {
    let Some(m) = station().captures(name) else { return name.to_string() };
    let city: Vec<String> = m[1].split_whitespace().map(names::title_word).collect();
    format!("{} {}", &m[2], city.join(" "))
}

fn channel_way(c: &LiveChannel, evidence: Evidence, when: When) -> Way {
    // A network's stations are one way, with the station to choose: fifty of them would crowd out the rest.
    let network = network_of(c);
    Way {
        title: network.map_or_else(|| station_name(&c.name), str::to_string),
        stations: network.and(c.copies.first()).map(|best| (c.name.clone(), best.clone())).into_iter().collect(),
        region: c.region.to_string(),
        logo: network.map_or_else(|| c.logo.clone(), network_logo),
        evidence,
        when,
        copies: c.copies.clone(),
        quality: c.qualities.iter().copied().max().unwrap_or(0),
        regions: country(&c.region),
    }
}

/// Adds a way. One already listed under that name and time keeps its (stronger) evidence and gains the copies.
fn add(ways: &mut Vec<Way>, way: Way) {
    match ways.iter_mut().find(|w| w.title == way.title && w.when == way.when && (w.evidence == Evidence::Slot || w.region == way.region)) {
        Some(w) => {
            w.quality = w.quality.max(way.quality);
            for r in way.regions {
                if !w.regions.contains(&r) {
                    w.regions.push(r);
                }
            }
            for c in way.copies {
                if !w.copies.contains(&c) {
                    w.copies.push(c);
                }
            }
            for s in way.stations {
                if !w.stations.contains(&s) {
                    w.stations.push(s);
                }
            }
        }
        None => ways.push(way),
    }
}

// ---- Words -------------------------------------------------------------------------------------------------------

fn names_sport(sport: &str, name: &str) -> bool {
    channel_words(sport).is_some_and(|w| w.is_match(name))
}

/// How a sport's own channels, and slots, are named.
fn channel_words(sport: &str) -> Option<&'static Regex> {
    static WORDS: OnceLock<HashMap<&'static str, Regex>> = OnceLock::new();
    WORDS
        .get_or_init(|| {
            compile(&[
                ("f1", r"\bF1\b|FORMULA 1|FORMULA ONE"),
                ("cricket", r"CRICKET|WILLOW"),
                ("nba", r"\bNBA\b"),
                ("nfl", r"NFL NETWORK|NFL RED ?ZONE"),
                ("nhl", r"NHL NETWORK"),
                ("mlb", r"MLB NETWORK"),
                ("afl", r"FOX FOOTY|\bAFL\b"),
                ("nrl", r"FOX LEAGUE|\bNRL\b"),
                ("motogp", r"MOTO ?GP"),
                ("indycar", r"INDY ?CAR"),
                ("nascar", r"NASCAR"),
                ("ufc", r"\bUFC\b"),
                ("pfl", r"\bPFL\b"),
                ("boxing", r"\bBOXING\b"),
                ("wwe", r"\bWWE\b"),
                ("darts", r"\bDARTS\b"),
                ("snooker", r"\bSNOOKER\b"),
                ("tennis", r"\bTENNIS\b|\bATP\b|\bWTA\b"),
                ("golf", r"\bGOLF\b|\bPGA\b"),
                ("rugby", r"\bRUGBY\b"),
                ("nbl", r"\bNBL\b"),
                ("wnba", r"\bWNBA\b"),
                ("laliga", r"\bLA ?LIGA"),
                ("bundesliga", r"\bBUNDESLIGA\b"),
                ("seriea", r"\bSERIE A\b"),
                ("ligue1", r"\bLIGUE 1\b"),
                ("mls", r"\bMLS\b"),
            ])
        })
        .get(sport)
}

/// How a guide's titles name a sport. Sports always listed as a matchup need none.
const TITLE_WORDS: &[(&str, &str)] = &[
    ("cricket", r"cricket|\bashes\b|\btest\b.{0,24}\bday\b|\bday \d\b.{0,24}\btest\b|\bW?BBL\b|big bash|\bIPL\b|\bPSL\b|\bCPL\b|\bSA20\b|\bILT20\b|\bT20|\bT10\b|\bODI\b|one[- ]day int|sheffield shield|ranji trophy|the hundred|blackcaps|white ferns|proteas|windies"),
    ("f1", r"formula 1|formula one|\bF1\b"),
    ("motogp", r"moto ?gp|\bmoto[23]\b"),
    ("indycar", r"indy ?car|indy 500"),
    ("nascar", r"nascar"),
    ("nba", r"\bNBA\b"),
    ("nfl", r"\bNFL\b"),
    ("nhl", r"\bNHL\b"),
    ("mlb", r"\bMLB\b"),
    ("afl", r"\bAFLW?\b"),
    ("nrl", r"\bNRLW?\b|state of origin"),
    ("ufc", r"\bUFC\b"),
    ("tennis", r"\btennis\b|\bATP\b|\bWTA\b|wimbledon|roland[- ]garros"),
    ("golf", r"\bgolf\b|\bPGA\b"),
    ("rugby", r"\brugby (union|premiership|championship)\b|super rugby|six nations"),
    ("darts", r"\bdarts\b"),
    ("snooker", r"\bsnooker\b"),
    ("boxing", r"\bboxing\b"),
    ("wwe", r"\bWWE\b"),
];

fn compile(words: &[(&'static str, &str)]) -> HashMap<&'static str, Regex> {
    words.iter().map(|(k, w)| (*k, Regex::new(&format!("(?i){w}")).expect("pattern"))).collect()
}

rx!(replay_title, r"(?i)highlights|\bhlts\b|classic|reload|replay|rewind|review|best of|in 30|preview|magazine|weekly|news|podcast|documentary|greatest|countdown|\bshow\b|talk|academy|\(R\)");
rx!(matchup_title, r"(?i)\S\s+(v|vs\.?)\s+\S");
// What guides write when they have nothing to say.
rx!(filler_title, r"(?i)^\W*$|^(no (information|programme|program|data|epg)\b.*|to be announced|tba|off air|sign off|paid programm?ing|programming|teleshopping|close ?down|time ?shift \d+)\W*$");

fn read_title(title: &str) -> Title {
    static SPORTS: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    let sports = SPORTS.get_or_init(|| {
        let mut all = compile(TITLE_WORDS);
        TITLE_WORDS.iter().map(|(k, _)| (*k, all.remove(k).unwrap())).collect()
    });
    // The F1 Academy is another series.
    let academy = title.to_lowercase().contains("f1 academy");
    Title {
        sport: sports.iter().find(|(k, w)| !(academy && *k == "f1") && w.is_match(title)).map(|(k, _)| *k),
        matchup: matchup_title().is_match(title),
        replay: replay_title().is_match(title),
        filler: filler_title().is_match(title),
    }
}

rx!(slot_tag, r"^\s*[A-Za-z0-9&+]{1,10}(?:\s*\d{1,3})?\s*:\s*");
rx!(eventish, r"(?i)\b(vs?\.?|at)\s+\S|\s@\s|\bGP\b|GRAND PRIX|\bRACE\b|QUALI|PRACTICE|SPRINT|\bFP\d|\bMATCH\b|\bFINAL");
// Slots often name only the competition. Not for channel names, where these words mean other things.
rx!(cricket_leagues, r"(?i)\bT10\b|\bT20|\bIPL\b|\bW?BBL\b|BIG BASH|\bSA20\b|\bILT20\b|\bODI\b|SHEFFIELD SHIELD|RANJI TROPHY");
rx!(feed_category, r"(?i)PPV|TEAM|REPLAY|EVENT|PASS");
rx!(not_live, r"(?i)\b(REPLAY|HIGHLIGHTS|INFO)\b");
rx!(numbered, r"\s\d{1,3}$");

rx!(side_words, r"(?i)ON[ -]?B+OARD|\bBONUS\b|PIT ?LANE|DRIVER (TRACKER|CAM)|\bTRACKER\b|\bTRACKING\b|\bTIMING\b|DATA CHANNEL|-DATA\b|\bF1 CAR\b|\bCAR CAM|\bON ?CAM\b|HELICOPTER|\bAMBIENT\b|360 ?CAM");
// "F1: A DRIVER | A F1 TEAM | ABC". The middle must be a team: a channel that merely ends "| ABC" stays.
rx!(driver_feed, r"(?i)\|\s*[^|]*\b(TEAM|RACING|SCUDERIA|MOTORSPORTS?|F1)\b[^|]*\|\s*[A-Z]{3}\s*$");

/// An onboard camera, a driver's feed, the pit lane or timing data: not something to watch the sport on.
pub(super) fn side_feed(name: &str) -> bool {
    side_words().is_match(name) || driver_feed().is_match(name)
}

rx!(driver, r"(?i)^(?:[^:|]*:)?\s*([^|:]+?)\s*\|");

/// "F1: OLIVER BEARMAN | HAAS F1 TEAM | BEA" → "Bearman".
fn driver_name(name: &str) -> Option<String> {
    let name = driver_feed().is_match(name).then(|| driver().captures(name)).flatten()?;
    name[1].split_whitespace().next_back().map(names::title_word)
}

rx!(feed_tag, r"^[^:|]*[:|]\s*");
rx!(feed_words, r"(?i)^\s*(F1|FORMULA 1|MOTOGP|INDYCAR|NASCAR)\s+|\s+(CHANNEL|FEED|CAM)\s*$");

/// "F1 Pit Lane Channel" → "Pit lane".
fn feed_name(name: &str) -> String {
    let name = names::clean(&feed_tag().replace(name, ""));
    names::title_word(feed_words().replace_all(&name, "").trim())
}

rx!(session_name, r"(?i)\b(?:(?:FREE\s+)?PRACTICE|FP)\s*(\d)|\b(SPRINT\s+QUALI\w*|SPRINT\s+SHOOTOUT|SPRINT|QUAL\w*|RACE)\b");

/// The session of a race weekend a text names.
fn session_of(text: &str) -> Option<&'static str> {
    let c = session_name().captures(text)?;
    if let Some(n) = c.get(1) {
        return Some(match n.as_str() {
            "1" => "P1",
            "2" => "P2",
            "3" => "P3",
            _ => "P",
        });
    }
    let s = c[2].to_uppercase();
    Some(match s.as_str() {
        "RACE" => "RACE",
        "SPRINT" => "SPRINT",
        s if s.starts_with("SPRINT") => "SQ",
        _ => "QUALI",
    })
}

/// What a slot is called when its category says nothing true about it.
const UNNAMED_SLOT: &str = "Event stream";
rx!(slot_suffix, r"(?i)\s+(PPV|VIP|RAW|HD|60FPS|EVENTS?)\b.*$");

const SOCCER: &[&str] = &["epl", "ucl", "europa", "efl", "facup", "laliga", "bundesliga", "seriea", "ligue1", "spfl", "aleague", "mls", "saudi", "wsl"];
/// What "football" may mean, depending on who says it.
const FOOTBALL: &[&str] = &["epl", "ucl", "europa", "efl", "facup", "laliga", "bundesliga", "seriea", "ligue1", "spfl", "aleague", "mls", "saudi", "wsl", "nfl", "ncaaf"];

/// Whether a slot's heading ("Rugby 12", "US| SOCCER PPV") is another sport's than `sport`.
fn names_another(heading: &str, sport: &str) -> bool {
    static FAMILIES: OnceLock<Vec<(Regex, &'static [&'static str])>> = OnceLock::new();
    let families = FAMILIES.get_or_init(|| {
        let all: &[(&str, &'static [&'static str])] = &[
            (r"\b(SOCCER|FUTBOL|FÚTBOL|FUSSBALL|CALCIO)\b", SOCCER),
            (r"\bFOOTBALL\b", FOOTBALL),
            (r"\bCRICKET\b", &["cricket"]),
            (r"\b(NBA|BASKETBALL)\b", &["nba", "ncaab", "nbl", "wnba"]),
            (r"\bNFL\b", &["nfl"]),
            (r"\b(NHL|HOCKEY)\b", &["nhl"]),
            (r"\b(MLB|BASEBALL)\b", &["mlb"]),
            (r"\b(UFC|MMA)\b", &["ufc", "pfl"]),
            (r"\bF1\b|FORMULA 1|FORMULA ONE", &["f1"]),
            (r"MOTO ?GP", &["motogp"]),
            (r"\bNASCAR\b", &["nascar"]),
            (r"INDY ?CAR", &["indycar"]),
            (r"\bAFL\b", &["afl"]),
            (r"\bNRL\b", &["nrl"]),
            (r"\bRUGBY\b", &["nrl", "rugby"]),
            (r"\bTENNIS\b", &["tennis"]),
            (r"\bGOLF\b", &["golf"]),
            (r"\bDARTS\b", &["darts"]),
            (r"\bSNOOKER\b", &["snooker"]),
        ];
        all.iter().map(|(w, s)| (Regex::new(&format!("(?i){w}")).expect("pattern"), *s)).collect()
    });
    families.iter().any(|(w, fits)| !fits.contains(&sport) && w.is_match(heading))
}

/// The provider's name for a slot's family: "US| ESPN+ PPV" → "ESPN+". Providers file other sports' games under
/// "SOCCER PPV", so a family named for another sport than `sport` isn't used.
fn slot_family(slot: &EventSlot, sport: Option<&str>) -> String {
    let folded = fold_superscripts(&slot.category);
    let family = folded.split_once('|').map_or(folded.as_str(), |(_, f)| f).trim();
    let family = slot_suffix().replace(family, "");
    let wrong = sport.is_some_and(|s| names_another(&family, s));
    if family.trim().is_empty() || wrong {
        return UNNAMED_SLOT.into();
    }
    let word = |w: &str| {
        let keep = w.chars().count() <= 4 || !w.chars().all(char::is_alphabetic);
        if keep { w.to_string() } else { names::title_word(w) }
    };
    family.split_whitespace().map(word).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::super::channels::{build, Row};
    use super::super::events::{utc, variants, Side};
    use super::super::identity::Identities;
    use super::*;

    const NOW: &str = "2026-11-18T01:30:00Z";

    fn row(id: &str, name: &str, category: &str, guide: &str) -> Row {
        Row { id: id.into(), name: name.into(), category: category.into(), guides: guide.split_whitespace().map(String::from).collect(), ..Default::default() }
    }
    fn game() -> SportEvent {
        let side = |names: &[&str]| Side { names: variants(names.iter().copied()), ..Default::default() };
        SportEvent {
            id: "g".into(), sport: "nba".into(), title: "Alpha Owls at Beta Foxes".into(),
            sides: vec![side(&["Alpha Owls", "Owls"]), side(&["Beta Foxes", "Foxes"])],
            start: utc("2026-11-18T01:00Z").unwrap(), live: true, broadcasters: vec!["Example Net".into(), "Svc+".into()], days: 1,
            ..Default::default()
        }
    }
    fn find(rows: &[Row], guide: &[(&str, Vec<Programme>)], events: &[SportEvent], follow: &[&str], regions: &[&str]) -> Vec<Listing> {
        let channels = build(rows, &Identities::default());
        let regions: Vec<String> = regions.iter().map(|r| r.to_string()).collect();
        let follow: Vec<String> = follow.iter().map(|r| r.to_string()).collect();
        let by_id = |id: &str| guide.iter().find(|(g, _)| *g == id).map(|(_, l)| l.as_slice());
        Finder::new(&channels, by_id, &regions, utc(NOW).unwrap(), &mut Titles::default()).listings(events, &follow)
    }
    fn at(start: &str, end: &str, title: &str) -> Programme {
        (utc(start).unwrap(), utc(end).unwrap(), title.into())
    }

    #[test]
    fn a_game_gathers_every_way_to_watch_it() {
        let all = find(
            &[
                row("s1", "US (SVC 005) | Owls vs. Foxes (2026-11-17 20:00:10)", "US| PEACOCK PPV", ""),
                row("s2", "NEXT | Owls vs. Foxes | 2026-11-18", "US| LATER PPV", ""),
                row("s3", "Owls vs. Foxes replay (2026-11-17)", "US| REPLAY PPV", ""),
                row("s4", "- NO EVENT STREAMING - | PPV 9", "US| PEACOCK PPV", ""),
                row("c1", "AU: GENERAL SPORT 3 HD", "AU| SPORTS", "gs3"),
                row("c2", "US: EXAMPLE NET HD", "US| ENTERTAINMENT", ""),
                row("c3", "UK: EXAMPLE NET", "UK| ENTERTAINMENT", ""),
            ],
            &[("gs3", vec![at("2026-11-18T00:50Z", "2026-11-18T04:00Z", "NBA: Owls v Foxes")])],
            &[game()],
            &["nba"],
            &["AU"],
        );
        assert_eq!(all.len(), 1, "the guide's programme is the game, not a second listing: {all:#?}");
        let ways: Vec<_> = all[0].ways.iter().map(|w| (w.title.as_str(), w.evidence, w.when, w.copies.join(","))).collect();
        assert_eq!(ways, [
            ("General Sport 3", Evidence::Guide, When::Now, "c1".into()),
            ("Peacock", Evidence::Slot, When::Now, "s1".into()),
            ("Example NET", Evidence::Broadcaster, When::Now, "c2".into()),
            ("Replay", Evidence::Slot, When::Replay, "s3".into()),
        ]);
        assert!(all[0].on);
    }

    #[test]
    fn a_guide_may_name_the_cities_or_only_the_sport() {
        let mut e = game();
        e.sides[0].place = Some("Alphaville".into());
        e.sides[1].place = Some("Beta City".into());
        let rows = [
            row("cities", "UK: GENERAL SPORT 3", "UK| SPORTS", "a"),
            row("hockey", "UK: GENERAL SPORT 4", "UK| SPORTS", "b"),
            row("station", "US: EXAMPLE NET 5 AFFILIATE", "US| NEWS", "c"),
            row("another", "US: DIFFERENT 6 AFFILIATE", "US| NEWS", "c"),
        ];
        let show = |t: &str| vec![at("2026-11-18T01:00Z", "2026-11-18T04:00Z", t)];
        let guide = [("a", show("Alphaville vs Beta City - NBA Season")), ("b", show("NHL: Alphaville vs Beta City")), ("c", show("Live: NBA Basketball"))];
        let all = find(&rows, &guide, &[e], &["nba"], &[]);
        let mut copies: Vec<_> = all[0].ways.iter().map(|w| w.copies.join(",")).collect();
        copies.sort();
        assert_eq!(copies, ["cities", "station"], "{all:#?}");
    }

    #[test]
    fn a_guide_may_shorten_the_clubs_or_name_only_the_league() {
        let mut e = game();
        e.sport = "cricket".into();
        e.league = "Big Bash League".into();
        for (side, name) in e.sides.iter_mut().zip(["Sydney Sixers", "Brisbane Heat"]) {
            (side.names, side.place) = (vec![name.into()], Some("Australia".into()));
        }
        let rows = [
            row("clubs", "AU: GENERAL SPORT 3", "AU| SPORTS", "a"),
            row("league", "AU: GENERAL 7", "AU| GENERAL", "b"),
            row("later", "AU: GENERAL 8", "AU| GENERAL", "c"),
            row("hockey", "US: GENERAL SPORT 4", "US| SPORTS", "d"),
            row("one", "AU: GENERAL SPORT 5", "AU| SPORTS", "e"),
        ];
        let show = |t: &str| vec![at("2026-11-18T01:00Z", "2026-11-18T04:00Z", t)];
        let guide = [
            ("a", show("LIVE: BBL - Sixers v Heat")), ("b", show("BBL")), ("c", vec![at("2026-11-18T04:00Z", "2026-11-18T07:00Z", "BBL")]),
            ("d", show("NHL: Sixers v Heat")), ("e", show("LIVE: BBL - Sixers v Stars")),
        ];
        let all = find(&rows, &guide, &[e.clone()], &["cricket"], &["AU"]);
        let mut copies: Vec<_> = all[0].ways.iter().map(|w| w.copies.join(",")).collect();
        copies.sort();
        assert_eq!(copies, ["clubs", "league"], "{all:#?}");
        assert_eq!(all[0].ways[0].copies, ["clubs"], "the one that names the game first");
        // A country is only ever its whole name.
        (e.sides[0].names, e.sides[0].place) = (vec!["South Africa".into()], Some("South Africa".into()));
        assert!(!Wanted::new(&e).in_title(&title_words("LIVE: BBL - Africa v Heat"), true));
    }

    #[test]
    fn an_american_evenings_date_and_cities_name_the_game() {
        // 00:30 UTC on the 18th is the evening of the 17th there.
        let mut e = game();
        for (side, place) in e.sides.iter_mut().zip(["Alpha City", "Betaville"]) {
            side.place = Some(place.into());
        }
        let rows = [
            row("utc", "Live | Owls @ Foxes | NBA | 2026-11-18", "BE| DAZN PPV", ""),
            row("est", "LIVE | ALP - OWLS VS BET - FOXES | Tue 17 Nov 19:30 EST (US) | US: NBA PASS PPV 4", "US| NBA PASS PPV", ""),
            row("city", "NBA: Alpha City vs Betaville @ Nov 17 7:30 PM :Example+  01", "CA| EXAMPLE PPV", ""),
            row("other", "Hockey: Alpha City vs Betaville @ Nov 17 7:30 PM :Example+  02", "CA| EXAMPLE PPV", ""),
        ];
        let all = find(&rows, &[], &[e], &["nba"], &[]);
        assert_eq!(all.len(), 1, "{all:#?}");
        let mut copies: Vec<_> = all[0].ways.iter().flat_map(|w| w.copies.clone()).collect();
        copies.sort();
        assert_eq!(copies, ["city", "est", "utc"], "{all:#?}");
    }

    #[test]
    fn an_old_race_and_a_talk_show_are_not_events() {
        let rows = [
            row("race", "Live | Example Indy 200 | IndyCar Practice 2 2026 | DK: EXAMPLE PPV 56", "DK| EXAMPLE PPV", ""),
            row("talk", "NBA Tip-Off @ Nov 18 11:00 :Example+  18", "CA| EXAMPLE PPV", ""),
        ];
        assert_eq!(find(&rows, &[], &[], &["nba", "indycar"], &[]), []);
    }

    #[test]
    fn a_networks_stations_are_one_way() {
        let e = SportEvent { broadcasters: vec!["ABC".into()], ..game() };
        let rows = [
            row("ny", "US: ABC 7 WABC New York", "US| ABC", ""),
            row("la", "US: ABC 7 KABC Los Angeles", "US| ABC", ""),
            row("nbc", "US: NBC 4 WNBC New York", "US| NBC", ""),
        ];
        let all = find(&rows, &[], &[e], &["nba"], &[]);
        assert_eq!(all[0].ways.len(), 1, "{all:#?}");
        assert_eq!((all[0].ways[0].title.as_str(), all[0].ways[0].stations.len()), ("ABC", 2));
    }

    #[test]
    fn a_finished_game_offers_only_replays() {
        let over = SportEvent { live: false, finished: true, ..game() };
        let rows = [
            row("s1", "US (SVC 005) | Owls vs. Foxes (2026-11-17 20:00:10)", "US| PEACOCK PPV", ""),
            row("c2", "US: EXAMPLE NET HD", "US| ENTERTAINMENT", ""),
        ];
        let all = find(&rows, &[], &[over], &["nba"], &[]);
        assert_eq!((all.len(), &all[0].ways), (1, &vec![]));
    }

    #[test]
    fn a_finished_games_slot_isnt_another_game_on_now() {
        let rows = [row("s1", "LIVE | NBA: Alpha Owls Vs Beta Foxes", "US| NBA PPV", "")];
        for hours in [3, 7, 20] {
            let over = SportEvent { live: false, finished: true, start: utc(NOW).unwrap() - hours * HOUR, ..game() };
            let all = find(&rows, &[], &[over], &["nba"], &[]);
            assert_eq!(all.len(), 1, "{hours} hours after it began: {all:#?}");
            assert!(!all[0].on && all[0].ways.is_empty());
        }
        // One no schedule has is still shown.
        assert!(find(&rows, &[], &[], &["nba"], &[]).iter().any(|l| l.on));
    }

    #[test]
    fn a_race_weekends_sessions_stay_apart() {
        let session = |name: &str, start: &str, words: &[&str]| SportEvent {
            id: name.into(), sport: "f1".into(), title: format!("Example Grand Prix · {name}"), session: Some(name.into()),
            start: utc(start).unwrap(), end: Some(utc(start).unwrap() + HOUR),
            word_groups: vec![vec!["Example".into()], words.iter().map(|w| w.to_string()).collect()], ..Default::default()
        };
        let all = find(
            &[
                row("p1", "EXAMPLE: PRACTICE 1 | Tue 17 Nov", "US| SVC F1 PPV", ""),
                row("p3", "EXAMPLE: PRACTICE 3 | Wed 18 Nov", "US| SVC F1 PPV", ""),
                row("cam", "EXAMPLE: PRACTICE 1 ONBOARD", "US| SVC F1 PPV", ""),
                row("sky", "UK: SKY SPORTS F1 HD", "UK| SPORTS", ""),
            ],
            &[],
            &[session("Practice 1", "2026-11-18T01:00Z", &["practice", "fp1"]), session("Practice 3", "2026-11-18T20:00Z", &["practice", "fp3"])],
            &["f1"],
            &["GB"],
        );
        let ways = |i: usize| all[i].ways.iter().map(|w| w.copies.join(",")).collect::<Vec<_>>();
        assert_eq!(ways(0), ["sky", "p1"]);
        assert_eq!(ways(1), ["sky", "p3"]);
        assert_eq!((all[0].on, all[1].on), (true, false));
    }

    #[test]
    fn one_programme_on_several_channels_is_one_listing() {
        let rows = [
            row("1", "UK: EXAMPLE ONE HD", "UK| GENERAL", "e1"),
            row("2", "UK: OTHER CITY", "UK| GENERAL", "e2"),
            row("3", "FR: EXAMPLE TROIS", "FR| GENERAL", "e3"),
        ];
        let show = |a: &str| vec![at(a, "2026-11-18T02:00Z", "Example Bake Off"), at("2026-11-18T02:00Z", "2026-11-18T03:00Z", "The News")];
        let guide = [("e1", show("2026-11-18T01:00Z")), ("e2", show("2026-11-18T01:05Z")), ("e3", show("2026-11-18T01:00Z"))];
        let all = find(&rows, &guide, &[], &[], &["GB"]);
        assert_eq!(all.len(), 1, "{all:#?}");
        assert_eq!(all[0].ways.len(), 2);
        assert_eq!((all[0].genre, all[0].on), (Genre::Entertainment, true));
        assert_eq!(find(&rows, &[("e1", vec![at("2026-11-18T01:00Z", "2026-11-18T02:00Z", "No information")])], &[], &[], &[]).len(), 0);
    }

    /// A network the account has no channel or event streams of is said so; one it has isn't, nor a team's own app.
    #[test]
    fn networks_the_account_lacks_are_named() {
        let mut e = game();
        e.start = utc("2026-11-21T01:00Z").unwrap();
        e.live = false;
        e.broadcasters = ["Example Net", "NBA League Pass", "DAZN OWL", "Owls App", "owls.com", "Far Sports", "Far Sports"].map(String::from).into();
        let rows = [
            row("c", "US: EXAMPLE NET HD", "US| ENTERTAINMENT", ""),
            row("p", "US (NBA PASS 01) | Gulls vs. Terns (2026-11-18 20:00:10)", "US| NBA PASS PPV", ""),
            row("d", "BE (DAZN 01) | Gulls vs. Terns (2026-11-18 20:00:10)", "BE| DAZN PPV", ""),
        ];
        let all = find(&rows, &[], &[e], &["nba"], &["US"]);
        let l = all.iter().find(|l| l.id == "g").unwrap();
        assert_eq!((l.elsewhere.as_slice(), l.ways[0].title.as_str()), (["Far Sports".to_string()].as_slice(), "Example NET"));
    }

    /// "ABC 22 Burlington" is one of ABC's stations, under ABC's own logo.
    #[test]
    fn a_numbered_station_is_its_networks() {
        let mut e = game();
        e.broadcasters = vec!["ABC".into()];
        let guide = [("a", vec![at("2026-11-18T01:00Z", "2026-11-18T04:00Z", "NBA: Owls v Foxes")])];
        let all = find(&[row("b", "US: ABC 22 BURLINGTON", "US| ABC", "a")], &guide, &[e], &["nba"], &["US"]);
        let w = &all[0].ways[0];
        assert_eq!((w.title.as_str(), w.stations.len(), w.logo.is_some()), ("ABC", 1, true));
    }

    #[test]
    fn a_later_game_no_schedule_lists_is_still_found() {
        let rows = [row("1", "AU: GENERAL SPORT 3 HD", "AU| SPORTS", "gs3"), row("2", "ABU T10 LEAGUE - 22ND MATCH", "US| SOCCER PPV", "")];
        let guide = [("gs3", vec![
            at("2026-11-18T01:00Z", "2026-11-18T02:00Z", "Golf Weekly"),
            at("2026-11-18T05:00Z", "2026-11-18T08:00Z", "Alpha v Beta"),
            at("2026-11-18T08:00Z", "2026-11-18T09:00Z", "Alpha v Beta Highlights"),
        ])];
        let all = find(&rows, &guide, &[], &["cricket"], &["AU"]);
        let shown: Vec<_> = all.iter().map(|l| (l.title.as_str(), l.sport.as_deref(), l.on)).collect();
        assert_eq!(shown, [("Golf Weekly", Some("golf"), true), ("Alpha v Beta", None, false), ("ABU T10 LEAGUE - 22ND MATCH", Some("cricket"), false)]);
        assert_eq!(all[2].ways[0].title, UNNAMED_SLOT, "not soccer");
    }

    #[test]
    fn a_slot_headed_with_another_sport_isnt_the_game() {
        assert!(names_another("Rugby 12", "cricket") && names_another("SOCCER 3", "nba"));
        assert!(!names_another("Rugby 12", "nrl") && !names_another("NBA 04", "nba") && !names_another("US (ESPN+ 12)", "cricket"));
    }

    #[test]
    fn a_local_station_goes_by_its_call_sign_and_city() {
        assert_eq!(station_name("SALT LAKE CITY UT KJZZ IND 14 A3 PHILADELPHIA city"), "KJZZ Salt Lake City");
        assert_eq!(station_name("Fox Cricket"), "Fox Cricket");
    }

    #[test]
    fn a_game_on_many_slots_is_still_one_listing() {
        let mut rows: Vec<Row> = (0..12)
            .map(|i| row(&format!("s{i}"), "Owls vs. Foxes NBA (2026-11-17 20:00:10)", &format!("US| FAMILY{i} PPV"), ""))
            .collect();
        rows.push(row("talk", "NBA: NBA Today", "US| ESPN+ PPV", ""));
        let all = find(&rows, &[], &[game()], &["nba"], &[]);
        assert_eq!((all.len(), all[0].ways.len()), (1, WAYS), "{all:#?}");
    }

    #[test]
    fn side_feeds_and_sessions() {
        assert!(side_feed("F1: A DRIVER | EXAMPLE F1 TEAM | ABC"));
        assert!(side_feed("F1 PIT LANE"));
        assert!(!side_feed("US: EXAMPLE | ABC"));
        assert_eq!(driver_name("F1: A DRIVER | EXAMPLE F1 TEAM | ABC").as_deref(), Some("Driver"));
        assert_eq!(feed_name("F1: PIT LANE CHANNEL HD"), "Pit lane");
        assert_eq!(session_of("GP: FREE PRACTICE 3"), Some("P3"));
        assert_eq!(session_of("Sprint Qualifying"), Some("SQ"));
        assert_eq!(session_of("Qual"), Some("QUALI"));
        assert_eq!(session_of("Example Grand Prix"), None);
    }
}
