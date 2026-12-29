//! One [`LiveChannel`] per real channel. Providers list each many times (qualities, packages, spellings, countries);
//! those become its copies, best first. Event slots stay apart: what they carry changes with every event.

use super::classify::{self, Category, Genre, Kind};
use super::events::{slot_state, SlotState};
use super::find::side_feed;
use super::identity::Identities;
use super::lineup::{self, Lineup};
use super::{names, rx};
use crate::matching::fold_superscripts;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// One entry of a provider's live list.
#[derive(Debug, Clone, Default)]
pub struct Row {
    /// The caller's own key for the stream, given back in the results.
    pub id: String,
    pub name: String,
    pub category: String,
    /// The guide ids that list it: the provider's own first.
    pub guides: Vec<String>,
    pub logo: Option<String>,
    /// How many days back the provider keeps its programmes, 0 when it doesn't.
    pub archive_days: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiveChannel {
    /// `region:name key`: the same across refreshes while the provider keeps the name.
    pub key: String,
    pub name: String,
    pub logo: Option<String>,
    /// One text for all of a region, as `category` is for all of a category.
    pub region: Arc<str>,
    pub service: Option<&'static str>,
    pub genre: Genre,
    /// Its streams, in the order of [`sharpness`].
    pub copies: Vec<String>,
    /// Each copy's [`names::Normalized::quality`], in the same order.
    pub qualities: Vec<u32>,
    /// The copy to play a past programme from, and how many days back it goes. Full HD at most: a 4K archive is a
    /// lot to seek in.
    pub archive: Option<(String, u32)>,
    /// The provider's own name for it, when that says it is a camera or a data feed: cleaned, it no longer would.
    pub side_feed: Option<String>,
    /// IPTV-org's id, when the channel is known for certain.
    pub identity: Option<String>,
    /// The guide ids its copies carry, its own country's first, and its identity (which is one too).
    pub guides: Vec<String>,
    /// The provider's category for the best copy.
    pub category: Arc<str>,
}

/// Makes `word` the copy in `words` when it is there already.
fn share(word: &mut Arc<str>, words: &mut HashSet<Arc<str>>) {
    match words.get(word) {
        Some(w) => *word = w.clone(),
        None => { words.insert(word.clone()); }
    }
}

/// Where a copy comes among its channel's, by what its name says ([`names::Normalized::quality`]): the sharpest first. 8K
/// last, which few screens show and which is often only a package's name ("8K: SPORTS 1 SD"). One that says nothing is
/// seldom a small picture, or it would say so: before SD.
pub fn sharpness(quality: u32) -> (bool, std::cmp::Reverse<u32>) {
    (quality > 400, std::cmp::Reverse(if quality == 0 { 150 } else { quality }))
}

impl LiveChannel {
    fn best_first(&mut self) {
        if self.qualities.windows(2).all(|q| sharpness(q[0]) <= sharpness(q[1])) {
            return;
        }
        let mut both: Vec<(u32, String)> = std::mem::take(&mut self.qualities).into_iter().zip(std::mem::take(&mut self.copies)).collect();
        both.sort_by_key(|b| sharpness(b.0)); // stable: the provider's order within a quality
        (self.qualities, self.copies) = both.into_iter().unzip();
    }

    fn fit(&mut self, words: &mut HashSet<Arc<str>>) {
        let LiveChannel { key, name, region, copies, qualities, guides, category, .. } = self;
        share(region, words);
        share(category, words);
        [key, name].into_iter().chain(copies.iter_mut()).chain(guides.iter_mut()).for_each(String::shrink_to_fit);
        copies.shrink_to_fit();
        qualities.shrink_to_fit();
        guides.shrink_to_fit();
    }
}

/// A stream the provider renames for each event. What its name says is worked out when it changes, not per search.
#[derive(Debug, Clone)]
pub struct EventSlot {
    pub id: String,
    pub name: String,
    pub region: Arc<str>,
    pub category: Arc<str>,
    pub logo: Option<String>,
    /// [`names::Normalized::quality`] of the name.
    pub quality: u32,
    pub(super) state: SlotState,
    /// [`names::words`] of the name; empty when the slot has nothing worth matching.
    pub(super) words: String,
}

impl EventSlot {
    fn read_name(&mut self) {
        self.state = slot_state(&self.name, &self.category);
        let empty = matches!(self.state, SlotState::Idle | SlotState::Ended) || side_feed(&self.name);
        self.quality = names::normalize(&self.name).quality;
        self.words = if empty { String::new() } else { names::words(&self.name) };
    }
}

#[derive(Default)]
pub struct Channels {
    pub channels: Vec<LiveChannel>,
    /// The channels each country knows, as places in `channels`.
    pub lineup: Lineup,
    /// 24/7 single-show streams.
    pub loops: Vec<LiveChannel>,
    pub radio: Vec<LiveChannel>,
    pub slots: Vec<EventSlot>,
}

struct Member<'a> {
    row: &'a Row,
    name: String,
    class: classify::Class,
    quality: u32,
}

pub fn build(rows: &[Row], identities: &Identities) -> Channels {
    let mut groups: [HashMap<String, Vec<Member>>; 3] = Default::default();
    let mut slots = Vec::new();
    let mut categories: HashMap<&str, Category> = HashMap::new();
    for row in rows {
        let class = categories.entry(&row.category).or_insert_with(|| Category::new(&row.category)).classify(&row.name);
        let group = match class.kind {
            Kind::Divider => continue,
            Kind::EventSlot => {
                let mut slot = EventSlot {
                    id: row.id.clone(),
                    name: row.name.clone(),
                    region: class.region.into(),
                    category: row.category.as_str().into(),
                    logo: row.logo.clone(),
                    quality: 0,
                    state: SlotState::Idle,
                    words: String::new(),
                };
                slot.read_name();
                slots.push(slot);
                continue;
            }
            Kind::Channel => 0,
            Kind::Loop => 1,
            Kind::Radio => 2,
        };
        let name = names::clean(&row.name);
        let key = group_key(row, &class, &name);
        let quality = names::normalize(&row.name).quality;
        groups[group].entry(key).or_default().push(Member { row, name, class, quality });
    }
    let [channels, loops, radio] = groups;
    let mut channels = merge_identified(collect(channels, Some(identities)));
    let mut loops = collect(loops, None);
    let mut radio = collect(radio, None);

    // A logo many different channels share is the package's ("AT&T"), not theirs. An identity's own logo is.
    let mut uses: HashMap<String, usize> = HashMap::new();
    for c in channels.iter().chain(&loops) {
        if let Some(l) = &c.logo {
            *uses.entry(l.clone()).or_default() += 1;
        }
    }
    for c in channels.iter_mut().chain(&mut loops) {
        let shared = c.logo.as_ref().is_some_and(|l| uses[l] > 4);
        let own = c.identity.as_deref().and_then(|id| identities.guide(id)).and_then(|i| i.logo.as_ref());
        if shared && own != c.logo.as_ref() {
            c.logo = None;
        }
    }
    for list in [&mut channels, &mut loops, &mut radio] {
        list.sort_by_cached_key(|c| (c.name.to_lowercase(), c.key.clone()));
    }
    let lineup = lineup::build(&mut channels, identities);
    // Kept for as long as the app runs: without the room they were put together in.
    let mut words = HashSet::new();
    for list in [&mut channels, &mut loops, &mut radio] {
        // Only now: the copy first until here is the one that names the channel.
        list.iter_mut().for_each(LiveChannel::best_first);
        list.iter_mut().for_each(|c| c.fit(&mut words));
        list.shrink_to_fit();
    }
    for s in &mut slots {
        share(&mut s.region, &mut words);
        share(&mut s.category, &mut words);
        [&mut s.id, &mut s.name, &mut s.words].into_iter().for_each(String::shrink_to_fit);
    }
    slots.shrink_to_fit();
    Channels { channels, lineup, loops, radio, slots }
}

fn group_key(row: &Row, class: &classify::Class, name: &str) -> String {
    let region = &class.region;
    // A local station is one channel whatever each package calls it ("NBC WSTM Syracuse NY D",
    // "RK: NBC 3 Syracuse (WSTM)"): it goes by its call sign.
    if class.kind == Kind::Channel && (region == "US" || region == "CA") {
        if let Some(call) = call_sign(&row.name) {
            return format!("{region}:call:{call}");
        }
    }
    let key = names::key(name);
    if key.is_empty() {
        return format!("{region}:id{}", row.id); // no Latin letters: never merged
    }
    match language(&row.name) {
        Some(l) => format!("{region}:{l}:{key}"),
        None => format!("{region}:{key}"),
    }
}

fn collect(groups: HashMap<String, Vec<Member>>, identities: Option<&Identities>) -> Vec<LiveChannel> {
    groups.into_iter().map(|(key, members)| collapse(key, members, identities)).collect()
}

rx!(timeshift, r"(?i)\+\s?\d\b|\bWEST\b|\bPACIFIC\b");

fn collapse(key: String, mut members: Vec<Member>, identities: Option<&Identities>) -> LiveChannel {
    members.sort_by_key(|m| std::cmp::Reverse(m.quality)); // stable: the provider's order within a quality
    let best = &members[0];
    let region = best.class.region.clone();
    // A station's copies are named every which way ("DALLAS TX KXAS NBC 5 A3 MIAMI city"): take the plainest.
    let name = if key.contains(":call:") {
        let plain = |m: &&Member| (m.name.to_uppercase().ends_with(" CITY"), m.name.len());
        members.iter().min_by_key(plain).unwrap().name.clone()
    } else {
        best.name.clone()
    };
    let mut guides: Vec<String> = Vec::new();
    for id in members.iter().flat_map(|m| &m.row.guides).map(|g| g.trim()) {
        if !id.is_empty() && !guides.iter().any(|g| g == id) {
            guides.push(id.to_string());
        }
    }
    // Providers give a channel another country's guide by its name ("DE: SKY SPORT MIX" the British Sky Sports Mix's): its
    // own country's comes first.
    guides.sort_by_key(|g| region.len() == 2 && guide_country(g).is_some_and(|c| c != region));
    // The provider's guide id names the real channel outright, if the copies agree on one of this country (or the
    // region isn't a country). "+1" and "West" feeds carry the main channel's id but aren't it.
    let identity = identities.and_then(|all| {
        let mut known: Vec<_> = Vec::new();
        if !timeshift().is_match(&best.row.name) {
            for i in guides.iter().filter_map(|g| all.guide(g)) {
                if (i.country == region || region.len() != 2) && !known.iter().any(|k: &&super::identity::Identity| k.id == i.id) {
                    known.push(i);
                }
            }
        }
        if known.len() == 1 { Some(known[0]) } else { all.named(&name, &region) }
    });
    if let Some(i) = identity {
        if !guides.contains(&i.id) {
            guides.push(i.id.clone());
        }
    }
    let mut shown = identity.map_or_else(|| names::display_case(&name).into_owned(), |i| i.name.clone());
    if let Some(l) = language(&best.row.name) {
        shown = format!("{shown} · {}", names::title_word(l));
    }
    let genre = match best.class.genre {
        Genre::Local => Genre::Local, // even when the catalogue files the station as general
        by_category => identity
            .and_then(|i| classify::genre_of(&i.categories))
            .or((by_category != Genre::Other).then_some(by_category))
            .unwrap_or_else(|| classify::genre_from_name(&name)),
    };
    LiveChannel {
        name: shown,
        logo: identity.and_then(|i| i.logo.clone()).or_else(|| {
            members.iter().find_map(|m| m.row.logo.clone().filter(|l| l.starts_with("http")))
        }),
        service: members.iter().find_map(|m| m.class.service),
        genre,
        identity: identity.map(|i| i.id.clone()),
        guides,
        category: fold_superscripts(&best.row.category).into(),
        copies: members.iter().map(|m| m.row.id.clone()).collect(),
        qualities: members.iter().map(|m| m.quality).collect(),
        archive: members
            .iter()
            .filter(|m| m.row.archive_days > 0)
            .min_by_key(|m| (m.quality > 300, std::cmp::Reverse(m.quality)))
            .map(|m| (m.row.id.clone(), m.row.archive_days)),
        side_feed: side_feed(&best.row.name).then(|| best.row.name.clone()),
        region: region.into(),
        key,
    }
}

/// The country a guide's id ends in: "SkySports.uk", "KXAS-DT.us_locals1".
fn guide_country(id: &str) -> Option<String> {
    let end = id.rsplit_once('.')?.1;
    let code: String = end.chars().take_while(char::is_ascii_alphabetic).collect::<String>().to_uppercase();
    (code.len() == 2).then(|| if code == "UK" { "GB".into() } else { code })
}

/// Two spellings of one known channel ("C-SPAN", "C-SPAN 1") are one channel. Language feeds stay apart.
fn merge_identified(mut channels: Vec<LiveChannel>) -> Vec<LiveChannel> {
    channels.sort_by(|a, b| a.key.cmp(&b.key));
    let mut at: HashMap<(Arc<str>, String, String), usize> = HashMap::new();
    let mut out: Vec<LiveChannel> = Vec::with_capacity(channels.len());
    for c in channels {
        let Some(id) = c.identity.clone() else {
            out.push(c);
            continue;
        };
        let feed = c.name.split_once(" · ").map_or("", |(_, l)| l).to_string();
        match at.entry((c.region.clone(), id, feed)) {
            std::collections::hash_map::Entry::Occupied(o) => {
                let into = &mut out[*o.get()];
                into.copies.extend(c.copies);
                into.qualities.extend(c.qualities);
                into.archive = into.archive.take().or(c.archive);
                for g in c.guides {
                    if !into.guides.contains(&g) {
                        into.guides.push(g);
                    }
                }
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(out.len());
                out.push(c);
            }
        }
    }
    out
}

rx!(network, r"\b(NBC|CBS|FOX|ABC|CW|PBS|TELEMUNDO|UNIVISION|UNIMAS|MYNETWORK|MY ?TV|ION|CTV|GLOBAL|CITY|CBC)\b");
rx!(call, r"\b([KW][A-Z]{2,3}|C[A-Z]{3})\b");

/// "WSTM" from "NBC WSTM Syracuse": only beside a network's name, so "KIDS" or "WEST" isn't taken for a station.
fn call_sign(name: &str) -> Option<String> {
    const NOT: &[&str] = &[
        "WEST", "WILD", "KIDS", "WWE", "WNBA", "WIDE", "WEEK", "WAVE", "WIRE", "WINE", "WISE", "WEB", "KING", "CITY",
        "CBS", "CBC", "CTV", "CITV", "CNN", "CNBC", "CMT", "CW",
    ];
    let upper = fold_superscripts(name).to_uppercase();
    if !network().is_match(&upper) {
        return None;
    }
    call().find_iter(&upper).map(|m| m.as_str()).find(|c| !NOT.contains(c)).map(str::to_string)
}

/// "TELUGU: TV9" is a language's feed of a channel.
fn language(raw: &str) -> Option<&'static str> {
    const LANGUAGES: &[&str] = &[
        "HINDI", "TAMIL", "TELUGU", "TELEGU", "PUNJABI", "MALAYALAM", "MARATHI", "KANNADA", "BENGALI", "GUJARATI",
        "BHOJPURI", "ODIA", "URDU",
    ];
    let tag = raw.split_once(':')?.0.trim();
    LANGUAGES.iter().find(|l| l.eq_ignore_ascii_case(tag)).copied()
}

impl Channels {
    /// Channels per region, for a region picker.
    pub fn regions(&self) -> HashMap<&str, usize> {
        let mut out = HashMap::new();
        for c in &self.channels {
            *out.entry(&*c.region).or_default() += 1;
        }
        out
    }

    /// Gives the slots the provider has renamed since the list was read their new names.
    pub fn rename_slots(&mut self, names: &HashMap<String, String>) {
        for s in &mut self.slots {
            if let Some(n) = names.get(&s.id).filter(|n| **n != s.name) {
                s.name.clone_from(n);
                s.read_name();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::identity::Identity;
    use super::*;

    fn row(id: &str, name: &str, category: &str, guide: &str) -> Row {
        Row { id: id.into(), name: name.into(), category: category.into(), guides: guide.split_whitespace().map(String::from).collect(), ..Default::default() }
    }
    fn known(id: &str, name: &str, country: &str, aliases: &[&str], category: &str) -> Identity {
        Identity {
            id: id.into(), name: name.into(), country: country.into(), aliases: aliases.iter().map(|a| a.to_string()).collect(),
            categories: vec![category.into()], logo: Some(format!("https://logo/{id}")),
        }
    }

    #[test]
    fn copies_of_a_channel_are_one_best_quality_first() {
        let all = build(
            &[
                row("1", "UK: EXAMPLE ONE SD", "UK| GENERAL", ""),
                row("2", "UK: EXAMPLE 1 ᵁᴴᴰ", "UK| VIP", ""),
                row("3", "US: EXAMPLE ONE HD", "US| GENERAL", ""),
            ],
            &Identities::default(),
        );
        let keys: Vec<_> = all.channels.iter().map(|c| (c.key.as_str(), c.copies.join(","))).collect();
        assert_eq!(keys, [("GB:example1", "2,1".into()), ("US:example1", "3".into())]);
    }

    /// Its games start with the first copy too, not only its page.
    #[test]
    fn a_channels_first_copy_is_one_to_play() {
        let ids = Identities::new(vec![known("Example.uk", "Example Sports", "GB", &["Example Sports Two"], "sports")]);
        let all = build(
            &[
                row("sd", "UK: EXAMPLE SPORTS SD", "UK| SPORT", ""),
                row("8k", "UK: EXAMPLE SPORTS 8K", "UK| SPORT", ""),
                row("raw", "UK: EXAMPLE SPORTS ᴿᴬᵂ", "UK| SPORT", ""),
                row("hd", "UK: EXAMPLE SPORTS HD", "UK| SPORT", ""),
                // Another spelling, which joins the others only once it's known to be the same channel.
                row("4k", "UK: EXAMPLE SPORTS TWO 4K", "UK| SPORT", ""),
            ],
            &ids,
        );
        assert_eq!(all.channels.len(), 1, "{:?}", all.channels);
        assert_eq!((all.channels[0].copies.join(","), &all.channels[0].qualities[..]), ("4k,hd,raw,sd,8k".into(), &[400, 200, 0, 100, 500][..]));
    }

    #[test]
    fn a_station_goes_by_its_call_sign() {
        let all = build(
            &[row("1", "US: NBC WSTM Syracuse NY D", "US| NBC", ""), row("2", "RK: NBC 3 Syracuse (WSTM)", "US| ROKU", "")],
            &Identities::default(),
        );
        assert_eq!(all.channels.len(), 1);
        assert_eq!(all.channels[0].copies.len(), 2);
        assert_eq!(call_sign("US: WILD KIDS WEST"), None);
    }

    #[test]
    fn an_identity_names_and_merges_channels() {
        let ids = Identities::new(vec![
            known("Example.us", "Example Channel", "US", &["Example 1"], "news"),
            known("Example.uk", "Example UK", "GB", &["Example 1"], "kids"),
        ]);
        let all = build(
            &[
                row("1", "US: EXAMPLE CHANNEL", "US| GENERAL", ""),
                row("2", "US: EXAMPLE ONE", "US| GENERAL", ""),
                row("3", "US: SOMETHING ELSE", "US| GENERAL", "example.US"),
                row("4", "US: EXAMPLE CHANNEL WEST", "US| GENERAL", "example.us"),
            ],
            &ids,
        );
        assert_eq!(all.channels.len(), 2, "{:?}", all.channels);
        assert_eq!(all.channels[0].name, "Example Channel");
        assert_eq!(all.channels[0].genre, Genre::News);
        assert_eq!(all.channels[0].copies.len(), 3);
        assert_eq!(all.channels[1].identity, None, "a timeshifted feed isn't the main channel");
    }

    #[test]
    fn a_channels_own_countrys_guide_comes_first() {
        let guides = |category: &str| build(&[row("1", "EXAMPLE MIX", category, "ExampleMix.uk"), row("2", "EXAMPLE MIX HD", category, "examplemix.de")], &Identities::default()).channels[0].guides.clone();
        assert_eq!(guides("DE| GENERAL"), ["examplemix.de", "ExampleMix.uk"]);
        assert_eq!(guides("UK| GENERAL"), ["ExampleMix.uk", "examplemix.de"]);
        assert_eq!((guide_country("A-DT.us_locals1").as_deref(), guide_country("A.uk").as_deref(), guide_country("A")), (Some("US"), Some("GB"), None));
    }

    #[test]
    fn a_packages_logo_is_no_channels_logo() {
        let rows: Vec<Row> = (0..6)
            .map(|i| Row { logo: Some("https://bundle.png".into()), ..row(&i.to_string(), &format!("US: CHANNEL {i}X"), "US| TV", "") })
            .collect();
        assert!(build(&rows, &Identities::default()).channels.iter().all(|c| c.logo.is_none()));
    }
}
