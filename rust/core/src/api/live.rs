//! A shared XMLTV index, loaded only for Live TV. Return a bounded time window and share
//! schedules across SD/HD variants. Channel keys use Android's playlist uid and stream id.
use super::*;
use crate::guides::{attr, xmltv_ms};
use jasktv_engine::live::{channels::Row, find::{self, Titles}, names};
use quick_xml::events::Event;
use std::{borrow::Cow, io::{BufRead, BufReader, Read}};

const LIVE: &str = "get_live_streams";
const HOUR: i64 = 3_600_000;
pub(super) use jasktv_engine::live::find::Programme;

#[derive(Default)]
pub(super) struct Guide {
    listings: Arc<Mutex<HashMap<String, Listing>>>,
    // Only one XMLTV parse at a time, even with multiple playlists.
    loading: Arc<AtomicBool>,
}

/// What `/api/live` answers.
#[derive(serde::Serialize)]
struct Window<'a> {
    from: i64,
    until: i64,
    stale: bool,
    preferred_regions: Vec<String>,
    guide_loading: bool,
    sorting: bool,
    groups: Vec<(String, &'static str)>,
    channels: Vec<Stream<'a>>,
    schedules: Vec<Vec<&'a Programme>>,
}

#[derive(serde::Serialize)]
struct Stream<'a> {
    key: String,
    name: Cow<'a, str>,
    category: &'a str,
    logo: Option<Cow<'a, str>>,
    favourite: bool,
    saved_order: Option<i64>,
    schedule: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<usize>,
}

#[derive(Default)]
struct Listing {
    lists: Vec<(PathBuf, SystemTime)>,
    guides: Vec<(PathBuf, SystemTime)>,
    guide_pending: bool,
    stations: List,
    /// `stations` was let go of, and is read from its file when it is wanted.
    put_away: bool,
    categories: HashMap<String, String>,
    schedules: Arc<HashMap<String, Vec<Programme>>>,
    about: Arc<About>,
    aliases: HashMap<String, String>,
    normalized_aliases: HashMap<String, String>,
}

/// By guide id, what it says below the title of a programme that starts then, for the few that may be a game and don't
/// name it in their title.
pub(super) type About = HashMap<String, Vec<(i64, Arc<str>)>>;

/// What a guide says of the programme that starts at `start`.
pub(super) fn said<'a>(about: &'a About, id: &str, start: i64) -> Option<&'a str> {
    about.get(id)?.iter().find(|a| a.0 == start).map(|a| &*a.1)
}

/// A playlist's channels, with all their words in one text. There are tens of thousands, of which a page shows a few: as JSON
/// objects 58,000 of them took 170 MB, and take 9 MB so.
#[derive(Default)]
struct List {
    text: String,
    stations: Vec<Station>,
}

/// Where a word is in the text, and how long it is.
type Word = (u32, u32);

struct Station {
    id: Word,
    name: Word,
    category: Word,
    epg: Word,
    logo: Word,
    /// Where it plays from, in a list that says so (an M3U's address, a Stalker portal's command).
    link: Word,
    archive_days: u8,
    adult: bool,
}

/// A field as providers send them: a word, a number for one, or nothing.
#[derive(Default)]
struct Loose(String);

impl<'de> serde::Deserialize<'de> for Loose {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Loose;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("a word or a number") }
            fn visit_str<E>(self, v: &str) -> Result<Loose, E> { Ok(Loose(v.to_string())) }
            fn visit_string<E>(self, v: String) -> Result<Loose, E> { Ok(Loose(v)) }
            fn visit_u64<E>(self, v: u64) -> Result<Loose, E> { Ok(Loose(v.to_string())) }
            fn visit_i64<E>(self, v: i64) -> Result<Loose, E> { Ok(Loose(v.to_string())) }
            fn visit_f64<E>(self, v: f64) -> Result<Loose, E> { Ok(Loose(v.to_string())) }
            fn visit_bool<E>(self, _: bool) -> Result<Loose, E> { Ok(Loose::default()) }
            fn visit_unit<E>(self) -> Result<Loose, E> { Ok(Loose::default()) }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<Loose, A::Error> { while a.next_element::<serde::de::IgnoredAny>()?.is_some() {} Ok(Loose::default()) }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<Loose, A::Error> { while a.next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?.is_some() {} Ok(Loose::default()) }
        }
        d.deserialize_any(V)
    }
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Sent {
    stream_id: Loose,
    name: Loose,
    category_id: Loose,
    epg_channel_id: Loose,
    stream_icon: Loose,
    is_adult: Loose,
    tv_archive: Loose,
    tv_archive_duration: Loose,
    url: Loose,
    cmd: Loose,
}

impl List {
    fn read(path: Option<PathBuf>) -> List {
        let Some(file) = path.and_then(|p| std::fs::File::open(p).ok()) else { return List::default() };
        List::from_reader(BufReader::new(file)).unwrap_or_default()
    }

    /// One channel at a time, so that reading takes no more than what is kept.
    fn from_reader(from: impl Read) -> Result<List, serde_json::Error> {
        struct V(List, HashMap<String, Word>);
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = List;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("a list of channels") }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(mut self, mut a: A) -> Result<List, A::Error> {
                while let Some(s) = a.next_element::<Sent>()? {
                    let mut put = |w: &str| { let at = self.0.text.len() as u32; self.0.text.push_str(w); (at, w.len() as u32) };
                    let category = *self.1.entry(s.category_id.0).or_insert_with_key(|c| put(c));
                    let days = if s.tv_archive.0 == "1" { s.tv_archive_duration.0.parse::<i64>().unwrap_or(0).clamp(1, 30) as u8 } else { 0 };
                    let logo = if s.stream_icon.0.starts_with("http") { put(&s.stream_icon.0) } else { (0, 0) };
                    let link = put(if s.url.0.is_empty() { &s.cmd.0 } else { &s.url.0 });
                    let station = Station { id: put(&s.stream_id.0), name: put(&s.name.0), epg: put(&s.epg_channel_id.0), category, logo, link, archive_days: days, adult: s.is_adult.0 == "1" };
                    self.0.stations.push(station);
                }
                self.0.text.shrink_to_fit();
                self.0.stations.shrink_to_fit();
                Ok(self.0)
            }
        }
        serde::Deserializer::deserialize_seq(&mut serde_json::Deserializer::from_reader(from), V(List::default(), HashMap::new()))
    }

    fn word(&self, (at, len): Word) -> &str { &self.text[at as usize..(at + len) as usize] }
}

fn rows(path: Option<PathBuf>) -> Vec<Value> {
    path.and_then(|p| std::fs::File::open(p).ok())
        .and_then(|f| serde_json::from_reader(BufReader::new(f)).ok())
        .unwrap_or_default()
}

/// The part of a guide being read.
enum Field {
    Name,
    Title,
    Subtitle,
    Description,
}

fn versions(paths: &[Option<PathBuf>]) -> Vec<(PathBuf, SystemTime)> {
    paths
        .iter()
        .flatten()
        .filter_map(|p| Some((p.clone(), p.metadata().ok()?.modified().ok()?)))
        .collect()
}

/// Whether a stream of a playlist can be asked for by its id. An Xtream login's are numbers; an M3U playlist's are made by
/// core ("tvg:…", "url:…") and a portal's are its own.
fn playable(id: &str, xtream: bool) -> bool {
    if xtream { id.parse::<u64>().is_ok() } else { !id.is_empty() }
}

impl Listing {
    fn refresh_lists(&mut self, core: &Core, source: &str) {
        let paths = [
            core.provider.cached_file(source, LIVE),
            core.provider.cached_file(source, "get_live_categories"),
        ];
        let lists = versions(&paths);
        if lists != self.lists {
            self.lists = lists;
            self.stations = List::read(paths[0].clone());
            self.put_away = false;
            self.categories = rows(paths[1].clone())
                .iter()
                .map(|v| (text(&v["category_id"]), text(&v["category_name"])))
                .collect();
        }
    }

    /// Reads the list again when it was put away.
    fn take_out(&mut self, core: &Core, source: &str) {
        if std::mem::take(&mut self.put_away) { self.stations = List::read(core.provider.cached_file(source, LIVE)); }
    }

    /// Lets the list go until it is asked for: once sorted into channels only a list that says where its channels play
    /// from is looked at again, and it is in a file.
    fn put_away(&mut self) {
        if !self.stations.stations.is_empty() && self.stations.stations.iter().all(|s| s.link.1 == 0) {
            self.stations = List::default();
            self.put_away = true;
        }
    }

    /// The list's streams, without those the viewer hid and adult ones.
    fn rows(&self, uid: &str, xtream: bool, marks: &HashMap<String, Value>, hidden: &[String], out: &mut Vec<Row>) {
        let unseen: HashSet<&String> = self
            .categories
            .iter()
            .filter(|(_, name)| name.to_uppercase().contains("ADULT") || is_hidden(name, hidden))
            .map(|(id, _)| id)
            .collect();
        for s in &self.stations.stations {
            let word = |w: Word| self.stations.word(w);
            let id = word(s.id);
            let key = format!("{uid}|{id}");
            let mark = marks.get(&key).unwrap_or(&Value::Null);
            let category = word(s.category);
            if !playable(id, xtream) || mark["h"] == true || s.adult || unseen.iter().any(|u| *u == category) {
                continue;
            }
            let category = self.categories.get(category).cloned().unwrap_or_default();
            let name = word(s.name).to_string();
            // The provider's own id, then the guide that lists this very name (core's network guide does).
            let mut guides = vec![word(s.epg).to_string()];
            guides.extend(self.aliases.get(&name.to_lowercase()).cloned());
            guides.retain(|g| !g.is_empty());
            out.push(Row {
                id: key,
                name: mark["n"].as_str().map_or(name, str::to_string),
                category,
                guides,
                logo: Some(word(s.logo)).filter(|l| !l.is_empty()).map(str::to_string),
                archive_days: s.archive_days.into(),
            });
        }
    }

    fn read_guides(&mut self, paths: &[(PathBuf, SystemTime)]) {
        let mut schedules: HashMap<String, Vec<Programme>> = HashMap::new();
        // A title is on many times a week and on many channels: 320,000 programmes had 57,000.
        let mut titles: HashSet<Arc<str>> = HashSet::new();
        let mut about = About::new();
        for (path, _) in paths {
            // Keep the provider's schedule when the supplementary guide has the same id.
            let mut programmes = HashMap::new();
            let mut said = About::new();
            if self.read_xml(path, &mut programmes, &mut said, &mut titles).is_ok() {
                for (id, mut list) in programmes {
                    if let Some(told) = said.remove(&id).filter(|_| !schedules.contains_key(&id)) {
                        about.insert(id.clone(), told);
                    }
                    list.sort_unstable();
                    list.dedup_by_key(|p| p.0);
                    list.shrink_to_fit();
                    schedules.entry(id).or_insert(list);
                }
            }
        }
        self.schedules = Arc::new(schedules);
        self.about = Arc::new(about);
    }

    fn read_xml(
        &mut self,
        path: &PathBuf,
        out: &mut HashMap<String, Vec<Programme>>,
        about: &mut About,
        titles: &mut HashSet<Arc<str>>,
    ) -> Result<(), quick_xml::Error> {
        let mut file = BufReader::new(std::fs::File::open(path)?);
        let input: Box<dyn Read> = if file.fill_buf()?.starts_with(&[31, 139]) {
            Box::new(flate2::read::MultiGzDecoder::new(file))
        } else {
            Box::new(file)
        };
        let mut reader = quick_xml::Reader::from_reader(BufReader::new(input));
        reader.config_mut().trim_text(true);
        let mut buf = Vec::new();
        let mut channel = String::new();
        let mut programme = None;
        let mut field = None;
        let mut value = String::new();
        // One whose title may be a game's without naming it, and what is said below that.
        let mut read = Titles::default();
        let mut unsaid: Option<(String, i64)> = None;
        let (mut subtitle, mut description) = (String::new(), String::new());
        let now = now_ms();
        let mut keep = |word: &str| match titles.get(word) {
            Some(t) => t.clone(),
            None => { let t: Arc<str> = word.into(); titles.insert(t.clone()); t }
        };
        loop {
            match reader.read_event_into(&mut buf)? {
                Event::Start(e) => match e.name().as_ref() {
                    b"channel" => channel = attr(&e, b"id").unwrap_or_default(),
                    b"programme" => {
                        programme = (|| {
                            let start = xmltv_ms(&attr(&e, b"start")?)?;
                            let end = xmltv_ms(&attr(&e, b"stop")?)?;
                            if end <= start || end < now - 24 * HOUR || start > now + 96 * HOUR {
                                return None;
                            }
                            Some((attr(&e, b"channel")?, start, end))
                        })()
                    }
                    b"display-name" if !channel.is_empty() => {
                        field = Some(Field::Name);
                        value.clear();
                    }
                    b"title" if programme.is_some() => {
                        field = Some(Field::Title);
                        value.clear();
                    }
                    // The first of each: a guide in several languages repeats them.
                    b"sub-title" if unsaid.is_some() && subtitle.is_empty() => {
                        field = Some(Field::Subtitle);
                        value.clear();
                    }
                    b"desc" if unsaid.is_some() && description.is_empty() => {
                        field = Some(Field::Description);
                        value.clear();
                    }
                    _ => {}
                },
                Event::Text(t) if field.is_some() => {
                    value.push_str(&t.unescape().unwrap_or_else(|_| String::from_utf8_lossy(&t)))
                }
                Event::CData(t) if field.is_some() => value.push_str(&String::from_utf8_lossy(&t)),
                Event::End(e) => match e.name().as_ref() {
                    b"channel" => channel.clear(),
                    b"programme" => {
                        programme = None;
                        if let Some((id, start)) = unsaid.take() {
                            let told = find::about(&subtitle, &description);
                            if !told.trim().is_empty() {
                                about.entry(id).or_default().push((start, keep(&told)));
                            }
                        }
                        subtitle.clear();
                        description.clear();
                    }
                    b"display-name" | b"title" | b"sub-title" | b"desc" => match field.take() {
                        Some(Field::Title) if !value.is_empty() => {
                            if let Some((id, start, end)) = programme.take() {
                                // A game is told by the day it's on: the guide is read again before the day after next.
                                if end > now - 12 * HOUR && start < now + 48 * HOUR && read.unsaid(&value) {
                                    unsaid = Some((id.clone(), start));
                                }
                                out.entry(id).or_default().push((start, end, keep(&value)));
                            }
                        }
                        Some(Field::Subtitle) => std::mem::swap(&mut subtitle, &mut value),
                        Some(Field::Description) => std::mem::swap(&mut description, &mut value),
                        Some(Field::Name) if !value.is_empty() => {
                            self.aliases
                                .entry(value.to_lowercase())
                                .and_modify(|id| {
                                    if *id != channel {
                                        id.clear()
                                    }
                                })
                                .or_insert_with(|| channel.clone());
                            let normalized = crate::guides::key(&value);
                            if normalized.len() >= 3 {
                                self.normalized_aliases
                                    .entry(normalized)
                                    .and_modify(|id| {
                                        if *id != channel {
                                            id.clear();
                                        }
                                    })
                                    .or_insert_with(|| channel.clone());
                            }
                        }
                        _ => {}
                    },
                    _ => {}
                },
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }
        Ok(())
    }
}

impl Guide {
    /// How many of each thing are held.
    pub(super) fn weight(&self) -> Value {
        let all = self.listings.lock().unwrap();
        json!(all.values().map(|l| json!({ "stations": l.stations.stations.len(), "stationBytes": l.stations.text.len() + l.stations.stations.len() * std::mem::size_of::<Station>(), "schedules": l.schedules.len(), "programmes": l.schedules.values().map(Vec::len).sum::<usize>(),
            "titleBytes": l.schedules.values().flatten().map(|p| p.2.len()).sum::<usize>(), "titles": l.schedules.values().flatten().map(|p| &*p.2).collect::<HashSet<_>>().len(),
            "about": l.about.values().map(Vec::len).sum::<usize>(), "aliases": l.aliases.len(), "normalized": l.normalized_aliases.len() })).collect::<Vec<_>>())
    }

    /// Return station lists immediately while a large guide is parsed on a background thread.
    /// Install the completed snapshot as one operation and keep previous programmes during refresh.
    fn refresh_guide(&self, core: &Core, source: &str, listing: &mut Listing) -> bool {
        let paths = versions(&[
            core.provider.cached_file(source, crate::provider::GUIDE),
            core.guides.file(source),
        ]);
        if paths.is_empty() || paths == listing.guides {
            return false;
        }
        if listing.guide_pending || self.loading.swap(true, Ordering::AcqRel) {
            return true;
        }
        listing.guide_pending = true;
        let listings = self.listings.clone();
        let loading = self.loading.clone();
        let source = source.to_string();
        let worker = std::thread::Builder::new()
            .name("jasktv-live-guide".into())
            .spawn(move || {
                let mut parsed = Listing::default();
                parsed.read_guides(&paths);
                if let Some(listing) = listings.lock().unwrap().get_mut(&source) {
                    // An empty or failed download should not replace a working guide.
                    if !parsed.schedules.is_empty() || listing.schedules.is_empty() {
                        listing.aliases = parsed.aliases;
                        listing.normalized_aliases = parsed.normalized_aliases;
                        listing.schedules = parsed.schedules;
                        listing.about = parsed.about;
                    }
                    listing.guides = paths;
                    listing.guide_pending = false;
                }
                loading.store(false, Ordering::Release);
            });
        if worker.is_err() {
            listing.guide_pending = false;
            self.loading.store(false, Ordering::Release);
        }
        true
    }

    /// The guide's window with every stream in it, for `take`: tens of thousands, so it's lent as it is held, not copied.
    fn window<T>(&self, core: &Core, query: &HashMap<String, String>, take: impl FnOnce(&Window) -> T) -> T {
        let now = now_ms();
        let from = query
            .get("from")
            .and_then(|s| s.parse().ok())
            .unwrap_or(now)
            .clamp(now - 24 * HOUR, now + 72 * HOUR);
        let until = from + 8 * HOUR;
        let profile = core.link.profile();
        let (playlists, channel_marks, saved_tv, preferred_regions) = core.link.synced(|s| {
            let marks = s
                .shared
                .iter()
                .filter(|((kind, _), _)| kind == "cm")
                .map(|((_, key), value)| (key.clone(), value.clone()))
                .collect::<HashMap<_, _>>();
            // My TV uses saved channel identities, independently of the old favourite mark.
            // Those of the profile this device is on.
            let saved = s
                .shared
                .iter()
                .filter_map(|((kind, key), value)| {
                    if kind != "tv" || !key.strip_prefix(&profile).is_some_and(|r| r.starts_with('|')) {
                        return None;
                    }
                    let source = value["s"].as_str()?;
                    let stream = value["id"].as_str()?;
                    Some((
                        format!("{source}|{stream}"),
                        (value["i"].as_i64().unwrap_or(0), text(&value["l"])),
                    ))
                })
                .collect::<HashMap<_, _>>();
            let regions: Vec<String> = s
                .settings
                .get("liveRegions")
                .and_then(|value| {
                    if let Some(text) = value.as_str() {
                        serde_json::from_str(text).ok()
                    } else {
                        serde_json::from_value(value.clone()).ok()
                    }
                })
                .unwrap_or_default();
            (s.every_playlist(), marks, saved, regions)
        });
        // What each stream is. Before the first sort is done, a plain list; ask again.
        let sorted = core.api.whats_on.channels();
        let sorting = sorted.is_none();
        let (groups, of) = sorted.as_deref().map(live_pages::groups).unwrap_or_default();
        let mut cache = self.listings.lock().unwrap();
        let mut channels = Vec::new();
        let mut schedules = Vec::new();
        let mut active = HashSet::new();
        let mut stale = false;
        let mut guide_loading = false;
        let mut lists = Vec::new();
        for (uid, p) in playlists {
            if !matches!(p["kind"].as_str(), Some("XTREAM" | "M3U" | "STALKER"))
                || p["enabled"] == false
            {
                continue;
            }
            let source = crate::provider::source_key(
                p["kind"].as_str().unwrap_or(""),
                &text(&p["url"]),
                &text(&p["username"]),
            );
            active.insert(source.clone());
            let listing = cache.entry(source.clone()).or_default();
            listing.refresh_lists(core, &source);
            listing.take_out(core, &source);
            guide_loading |= self.refresh_guide(core, &source, listing);
            stale |= core.provider.file(&source, LIVE).is_none() && !listing.stations.stations.is_empty();
            lists.push((uid, p["kind"] == "XTREAM", source));
        }
        cache.retain(|k, _| active.contains(k));
        for (uid, xtream, source) in &lists {
            let Some(listing) = cache.get(source) else { continue };
            // Partial event-slot refreshes live in Deltas until the next full list.
            let changes = renamed(core, source);
            let slots: HashMap<_, _> = changes.iter().map(|v| (text(&v["stream_id"]), v)).collect();
            let mut ids = HashMap::new();
            for station in &listing.stations.stations {
                let word = |w: Word| listing.stations.word(w);
                let id = word(station.id);
                if !playable(id, *xtream) {
                    continue;
                }
                let slot = slots.get(id);
                // What the slot is called now, else what the list says.
                let said = |field: &str, w: Word| slot.map_or_else(|| Cow::Borrowed(word(w)), |v| Cow::Owned(text(&v[field])));
                let key = format!("{uid}|{id}");
                let marks = channel_marks.get(&key).unwrap_or(&Value::Null);
                if marks["h"] == true {
                    continue;
                }
                let name = said("name", station.name);
                let epg = said("epg_channel_id", station.epg);
                let guide = listing
                    .schedules
                    .get_key_value(&*epg)
                    .or_else(|| {
                        listing
                            .schedules
                            .get_key_value(listing.aliases.get(&name.to_lowercase())?)
                    })
                    .or_else(|| {
                        listing.schedules.get_key_value(
                            listing.normalized_aliases.get(&crate::guides::key(&name))?,
                        )
                    });
                let schedule = guide.map(|(k, list)| {
                    *ids.entry(k).or_insert_with(|| {
                        let first = list.partition_point(|p| p.0 < from).saturating_sub(1);
                        schedules.push(list[first..].iter().take_while(|p| p.0 < until).filter(|p| p.1 > from).collect());
                        schedules.len() - 1
                    })
                });
                let category = listing
                    .categories
                    .get(&*said("category_id", station.category))
                    .map(String::as_str)
                    .unwrap_or("Other");
                let logo = Some(said("stream_icon", station.logo)).filter(|s| s.starts_with("https://") || s.starts_with("http://"));
                let saved = saved_tv.get(&key);
                let label = saved.map(|(_, label)| label.as_str()).filter(|label| !label.is_empty());
                let name = marks["n"].as_str().or(label).map_or(name, |n| Cow::Owned(n.to_string()));
                let group = of.get(key.as_str()).copied();
                channels.push(Stream { name, category, logo, favourite: marks["f"] == true, saved_order: saved.map(|(order, _)| *order), schedule, group, key });
            }
        }
        let got = take(&Window { from, until, stale, preferred_regions, guide_loading, sorting, groups, channels, schedules });
        cache.values_mut().for_each(Listing::put_away);
        got
    }

    /// The guide's window as the text it is sent as, and whether there is nothing in it.
    pub(super) fn window_text(&self, core: &Core, query: &HashMap<String, String>) -> (String, bool) {
        self.window(core, query, |w| (serde_json::to_string(w).unwrap_or_default(), w.channels.is_empty() && !w.guide_loading))
    }

    /// The category a stream is in, by its key.
    pub(super) fn category(&self, core: &Core, key: &str) -> Option<String> {
        self.window(core, &HashMap::new(), |w| w.channels.iter().find(|c| c.key == key).map(|c| c.category.to_string()))
    }
}

/// The event slots the provider has renamed since the last full list, by stream id.
fn renamed(core: &Core, source: &str) -> Vec<Value> {
    core.provider
        .deltas
        .as_ref()
        .and_then(|d| d.since(source, LIVE, d.indexed(source, LIVE)?))
        .and_then(|(json, _, _)| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

/// Whether a category is one the viewer hid: by its name (Rune), or by its cleaned key with or without the country
/// (the Android app: "GB:news", "news").
fn is_hidden(category: &str, hidden: &[String]) -> bool {
    if hidden.is_empty() {
        return false;
    }
    let n = names::normalize(category);
    let key = names::key(&n.base);
    let with_country = n.region.map(|r| format!("{r}:{key}"));
    hidden.iter().any(|h| h == category || *h == key || Some(h) == with_country.as_ref())
}

/// The enabled playlists with live channels: (playlist uid, provider key).
fn sources(core: &Core) -> Vec<(String, String)> {
    let playlists = core.link.synced(|s| s.every_playlist());
    playlists
        .into_iter()
        .filter(|(_, p)| {
            matches!(p["kind"].as_str(), Some("XTREAM" | "M3U" | "STALKER")) && p["enabled"] != false
        })
        .map(|(uid, p)| {
            let kind = p["kind"].as_str().unwrap_or("");
            let source = crate::provider::source_key(kind, &text(&p["url"]), &text(&p["username"]));
            (uid, source)
        })
        .collect()
}

/// One playlist's live list as [`super::whats_on`] reads it.
pub(super) struct Stations {
    /// Which files it was read from: changes when the list or its guide does.
    pub versions: Vec<(PathBuf, SystemTime)>,
    pub schedules: Arc<HashMap<String, Vec<Programme>>>,
    pub about: Arc<About>,
    /// Stream key to its slot's new name.
    pub renamed: HashMap<String, String>,
}

impl Guide {
    /// Every playlist's guide and what it was read from, and whether a guide is still being read.
    pub(super) fn stations(&self, core: &Core) -> (Vec<Stations>, bool) {
        core.guides.want();
        let mut cache = self.listings.lock().unwrap();
        let mut loading = false;
        let out = sources(core)
            .into_iter()
            .map(|(uid, source)| {
                let listing = cache.entry(source.clone()).or_default();
                listing.refresh_lists(core, &source);
                loading |= self.refresh_guide(core, &source, listing);
                Stations {
                    versions: listing.lists.iter().chain(&listing.guides).cloned().collect(),
                    schedules: listing.schedules.clone(),
                    about: listing.about.clone(),
                    renamed: renamed(core, &source)
                        .iter()
                        .map(|v| (format!("{uid}|{}", text(&v["stream_id"])), text(&v["name"])))
                        .collect(),
                }
            })
            .collect();
        (out, loading)
    }

    /// Whether there is a playlist that can have channels.
    pub(super) fn any(&self, core: &Core) -> bool { !sources(core).is_empty() }

    /// Every stream of every playlist, for sorting into channels.
    pub(super) fn rows(&self, core: &Core, marks: &HashMap<String, Value>, hidden: &[String]) -> Vec<Row> {
        let mut cache = self.listings.lock().unwrap();
        let mut out = Vec::new();
        for (uid, source) in sources(core) {
            if let Some(listing) = cache.get_mut(&source) {
                listing.take_out(core, &source);
                let xtream = core.link.synced(|s| s.playlists.get(&uid).is_some_and(|p| p["kind"] == "XTREAM"));
                listing.rows(&uid, xtream, marks, hidden, &mut out);
            }
        }
        cache.values_mut().for_each(Listing::put_away);
        out
    }

    /// The names of every playlist's live categories, in order.
    pub(super) fn categories(&self, core: &Core) -> Vec<String> {
        let mut cache = self.listings.lock().unwrap();
        let mut out = std::collections::BTreeSet::new();
        for (_, source) in sources(core) {
            let listing = cache.entry(source.clone()).or_default();
            listing.refresh_lists(core, &source);
            out.extend(listing.categories.values().cloned());
        }
        out.into_iter().collect()
    }

    /// Whether a station is in the cached lists, including whether an Xtream id is a number.
    pub(super) fn cached(&self, core: &Core, key: &str) -> bool {
        let Some(rest) = key.strip_prefix("live|") else { return false };
        let Some((uid, id)) = rest.split_once('|') else { return false };
        let kind = core.link.synced(|s| {
            let p = s.playlists.get(uid)?;
            if p["enabled"] == false { return None; }
            p["kind"].as_str().map(str::to_string)
        });
        match kind.as_deref() {
            Some("XTREAM") => id.parse::<u64>().is_ok(),
            Some("M3U" | "STALKER") => {
                let source = core.link.synced(|s| {
                    let p = s.playlists.get(uid)?;
                    let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
                    Some(crate::provider::source_key(text("kind"), text("url"), text("username")))
                });
                source.is_some_and(|source| self.link(&source, id).is_some())
            }
            _ => false,
        }
    }

    /// Where a station plays from in a list that says so (an M3U's address, a Stalker portal's command), by stream id.
    fn link(&self, source: &str, id: &str) -> Option<String> {
        let listings = self.listings.lock().unwrap();
        let listing = listings.get(source)?;
        let list = &listing.stations;
        let s = list.stations.iter().find(|s| list.word(s.id) == id)?;
        Some(list.word(s.link)).filter(|l| !l.is_empty()).map(str::to_string)
    }
}

/// Whether the playlist says this channel plays HLS rather than MPEG-TS. Room sharing relays raw bytes only.
pub(crate) fn configured_hls(core: &Core, key: &str) -> bool {
    let Some((uid, id)) = key.strip_prefix("live|").and_then(|rest| rest.split_once('|')) else { return false; };
    core.link.synced(|s| {
        let Some(p) = s.playlists.get(uid) else { return false; };
        if p["enabled"] == false { return false; }
        match p["kind"].as_str() {
            Some("XTREAM") => id.parse::<u64>().is_ok() && p["liveFormat"] != "MPEG_TS",
            _ => false,
        }
    })
}

pub(super) fn direct(core: &Core, key: &str) -> Option<String> {
    let (uid, id) = key.strip_prefix("live|")?.split_once('|')?;
    // M3U entries carry their playable URL; Stalker entries carry a cmd the portal resolves now.
    // (Live lists for both are synthesised in provider.rs; Xtream builds its URL below.)
    if let Some(kind) = core.link.synced(|s| {
        s.a_playlist(uid)
            .and_then(|p| p["kind"].as_str().map(str::to_string))
    }) {
        if kind == "M3U" || kind == "STALKER" {
            // Copy what resolving needs, then let the lock go: a Stalker create_link is network IO.
            let copied = core.link.synced(|s| {
                let p = s.a_playlist(uid)?;
                if p["enabled"] == false {
                    return None;
                }
                Some((
                    text_station_p(&p, "url").to_string(),
                    text_station_p(&p, "username").to_string(),
                    text_station_p(&p, "macAddress").to_string(),
                    text_station_p(&p, "userAgent").to_string(),
                ))
            })?;
            let source = crate::provider::source_key(&kind, &copied.0, &copied.1);
            let link = core.api.live.link(&source, id)?;
            if kind == "M3U" {
                return Some(crate::free::playing(link));
            }
            return core
                .provider
                .stalker_link(&copied.0, &copied.2, &copied.3, &link);
        }
    }
    let id = id.parse::<u64>().ok()?;
    core.link.synced(|s| {
        let p = s.playlists.get(uid)?;
        if p["enabled"] == false || p["kind"] != "XTREAM" {
            return None;
        }
        let ext = if p["liveFormat"] == "MPEG_TS" {
            "ts"
        } else {
            "m3u8"
        };
        Some(format!(
            "{}/live/{}/{}/{id}.{ext}",
            p["url"].as_str()?.trim_end_matches('/'),
            crate::search::enc(p["username"].as_str()?),
            crate::search::enc(p["password"].as_str()?)
        ))
    })
}

fn text_station_p<'a>(p: &'a Value, k: &str) -> &'a str {
    p.get(k).and_then(Value::as_str).unwrap_or("")
}

pub(super) fn favourite(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let Some(v) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else {
        return (400, json!({}));
    };
    let key = v["key"].as_str().unwrap_or_default();
    if !v["favourite"].is_boolean() || direct(core, &format!("live|{key}")).is_none() {
        return (400, json!({}));
    }
    let mut mark = core.link.shared("cm", key).unwrap_or_else(|| json!({}));
    mark["f"] = v["favourite"].clone();
    let ok = core.link.put_record("cm", key, mark).is_ok();
    (200, json!({"ok":ok}))
}

/// A core over a new temporary folder with the playlists `playlists` (uid to record), for tests outside this module.
#[cfg(test)]
pub(crate) fn test_core_with_playlists(tag: &str, playlists: serde_json::Value) -> std::sync::Arc<Core> {
    let dir = std::env::temp_dir().join(format!("jasktv-live-{tag}-{}-{}", std::process::id(), jasktv_engine::random_hex(4)));
    std::fs::create_dir_all(&dir).unwrap();
    let core = super::position_tests::test_core(&dir);
    for (uid, p) in playlists.as_object().unwrap() {
        core.link.put_record("pl", uid, p.clone()).unwrap();
    }
    core
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use jasktv_engine::live::channels;

    #[test]
    fn hidden_categories_match_as_either_app_saves_them() {
        let hide = |h: &str| is_hidden("UK| NEWS ᴴᴰ", &[h.to_string()]);
        assert!(hide("UK| NEWS ᴴᴰ") && hide("news") && hide("UK:news"));
        assert!(!hide("US:news") && !hide("newsround"));
        assert!(!is_hidden("UK| NEWS ᴴᴰ", &[]));
    }

    #[test]
    fn a_list_is_read_whatever_way_its_provider_writes_it() {
        let sent = r#"[{"num":1,"name":"UK| ONE","stream_id":7,"stream_icon":"http://a/l.png","epg_channel_id":null,"category_id":"3","is_adult":"0","tv_archive":1,"tv_archive_duration":"4","category_ids":[3]},
            {"name":"Two","stream_id":"8","stream_icon":"","epg_channel_id":"two.uk","category_id":3,"is_adult":1,"tv_archive":0,"tv_archive_duration":0},
            {"name":"Three","stream_id":"tvg:x","url":"http://m/3.ts","category_id":"4"},{"name":"Four","stream_id":"p1","cmd":"ffrt http://p/4","extra":{"a":[1]}}]"#;
        let l = List::from_reader(sent.as_bytes()).unwrap();
        let of = |n: usize| { let s = &l.stations[n]; [s.id, s.name, s.category, s.epg, s.logo, s.link].map(|w| l.word(w)) };
        assert_eq!(of(0), ["7", "UK| ONE", "3", "", "http://a/l.png", ""]);
        assert_eq!((of(1), l.stations[1].adult, l.stations[0].archive_days, l.stations[1].archive_days), (["8", "Two", "3", "two.uk", "", ""], true, 4, 0));
        assert_eq!((of(2)[5], of(3)[5], of(3)[2]), ("http://m/3.ts", "ffrt http://p/4", ""));
        assert!(List::from_reader(&b"{\"user_info\":1}"[..]).is_err() && List::from_reader(&b"[]"[..]).unwrap().stations.is_empty());
        // The rows made of it, as the channels are sorted from.
        let listing = Listing { stations: l, categories: HashMap::from([("3".to_string(), "UK| NEWS".to_string())]), ..Default::default() };
        let mut out = Vec::new();
        listing.rows("p", false, &HashMap::new(), &[], &mut out);
        assert_eq!(out.iter().map(|r| (r.id.as_str(), r.category.as_str(), r.archive_days)).collect::<Vec<_>>(), [("p|7", "UK| NEWS", 4), ("p|tvg:x", "", 0), ("p|p1", "", 0)]);
    }

    #[test]
    fn a_guide_keeps_what_is_said_of_a_game_its_title_doesnt_name() {
        let hour = now_ms() / HOUR;
        let time = |h: i64| {
            let (y, m, d) = jasktv_engine::live::events::date((hour + h) / 24);
            format!("{y:04}{m:02}{d:02}{:02}0000 +0000", (hour + h) % 24)
        };
        let show = |h: i64, title: &str, rest: &str| format!(r#"<programme channel="a.uk" start="{}" stop="{}"><title>{title}</title>{rest}</programme>"#, time(h), time(h + 1));
        let guide = format!(
            r#"<tv><channel id="a.uk"><display-name>A</display-name></channel>{}{}{}{}{}</tv>"#,
            show(0, "Live Test Cricket", "<desc>Day four, between Alpha &amp; Co and Beta.</desc><desc>Le jour quatre.</desc>"),
            show(1, "Premier League", "<sub-title>Alpha v Beta</sub-title><desc>Top-flight football.</desc>"),
            show(2, "Cricket Highlights", "<desc>Alpha v Beta.</desc>"),
            show(3, "The News", "<desc>Alpha v Beta.</desc>"),
            show(4, "Live Cricket", ""),
        );
        let path = std::env::temp_dir().join(format!("jasktv-guide-{}.xml", std::process::id()));
        std::fs::write(&path, guide).unwrap();
        let mut l = Listing::default();
        l.read_guides(&[(path.clone(), SystemTime::now())]);
        let _ = std::fs::remove_file(path);
        let titles: Vec<&str> = l.schedules["a.uk"].iter().map(|p| &*p.2).collect();
        assert_eq!(titles, ["Live Test Cricket", "Premier League", "Cricket Highlights", "The News", "Live Cricket"]);
        let told: Vec<_> = (0..5).map(|h| said(&l.about, "a.uk", (hour + h) * HOUR)).collect();
        assert_eq!(told, [Some(" day four | between alpha co and beta "), Some(" alpha v beta "), None, None, None]);
    }

    /// The channels and guides of a real provider's files, from JASKTV_LIVE (below).
    pub(in crate::api) fn real(given: &str) -> (channels::Channels, Vec<Stations>) {
        let [dir, guide, known] = given.split(':').map(PathBuf::from).collect::<Vec<_>>().try_into().unwrap();
        let categories = rows(Some(dir.join("get_live_categories.json"))).iter().map(|v| (text(&v["category_id"]), text(&v["category_name"]))).collect();
        let mut l = Listing { stations: List::read(Some(dir.join("get_live_streams.json"))), categories, ..Default::default() };
        l.read_guides(&[(guide, SystemTime::now())]);
        let mut list = Vec::new();
        l.rows("p", true, &HashMap::new(), &[], &mut list);
        let known = jasktv_engine::live::identity::Identities::new(serde_json::from_slice(&std::fs::read(known).unwrap()).unwrap());
        (channels::build(&list, &known), vec![Stations { versions: Default::default(), schedules: l.schedules, about: l.about, renamed: Default::default() }])
    }

    /// `JASKTV_LIVE=<provider folder>:<guide.xml.gz>:<catalogue.json> cargo test --release -- --ignored whats_on`:
    /// what is on now in real lists and guides, for regions the account needn't have picked.
    #[test]
    #[ignore = "needs a real provider's files"]
    fn whats_on_in_real_lists() {
        use jasktv_engine::live::{channels, classify::Genre, find::Finder, identity::Identities};
        let given = std::env::var("JASKTV_LIVE").expect("JASKTV_LIVE");
        let [dir, guide, known] = given.split(':').map(PathBuf::from).collect::<Vec<_>>().try_into().unwrap();
        let t = std::time::Instant::now();
        let mut l = Listing {
            stations: List::read(Some(dir.join("get_live_streams.json"))),
            categories: rows(Some(dir.join("get_live_categories.json")))
                .iter()
                .map(|v| (text(&v["category_id"]), text(&v["category_name"])))
                .collect(),
            ..Default::default()
        };
        l.read_guides(&versions(&[Some(dir.join("xmltv.xml")), Some(guide)]));
        println!("read in {:?}: {} guide channels", t.elapsed(), l.schedules.len());
        let t = std::time::Instant::now();
        let known = Identities::new(serde_json::from_slice(&std::fs::read(known).unwrap()).unwrap());
        let mut list = Vec::new();
        l.rows("p", true, &HashMap::new(), &[], &mut list);
        println!("rows and catalogue in {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let all = channels::build(&list, &known);
        println!("{} streams sorted in {:?}", list.len(), t.elapsed());
        for region in ["GB", "AU", "US"] {
            let here = || all.lineup.entries.iter().filter(|e| e.region == region);
            let found = here().filter(|e| !e.channels.is_empty()).count();
            let missing: Vec<_> = here().filter(|e| e.channels.is_empty()).map(|e| e.name).collect();
            println!("{region} line-up: {found} of {}; not on the playlist: {}", here().count(), missing.join(", "));
            for e in here().filter(|e| e.channels.len() > 1).take(12) {
                let of = |i: &usize| all.channels[*i].name.as_str();
                println!("   {} is {}, and {} more: {}", e.name, of(&e.channels[0]), e.channels.len() - 1, e.channels[1..].iter().take(5).map(of).collect::<Vec<_>>().join("; "));
            }
        }
        // The first reads the titles, the rest know them, as a refresh does.
        let mut titles = jasktv_engine::live::find::Titles::default();
        for region in ["AU", "GB", "US", "JP"] {
            let here: Vec<_> = all.channels.iter().filter(|c| *c.region == *region).collect();
            let listed = here.iter().filter(|c| c.guides.iter().any(|g| l.schedules.contains_key(g))).count();
            let regions = [region.to_string()];
            let t = std::time::Instant::now();
            let find = Finder::new(&all, |g| l.schedules.get(g).map(Vec::as_slice), |g, at| said(&l.about, g, at), &regions, now_ms(), &mut titles);
            println!("   finder made in {:?}", t.elapsed());
            let on = find.listings(&[], &[]);
            println!("{region}: {} channels, {listed} in a guide; {} listings in {:?}, {} on several channels, {} later games", here.len(), on.len(),
                t.elapsed(), on.iter().filter(|x| x.ways.len() > 1).count(), on.iter().filter(|x| !x.on).count());
            let mut shown = on.iter().filter(|x| x.genre != Genre::Sports).step_by((on.len() / 14).max(1)).take(14).collect::<Vec<_>>();
            shown.extend(on.iter().filter(|x| x.genre == Genre::Sports).take(14));
            for x in shown {
                let ways: Vec<_> = x.ways.iter().take(4).map(|w| w.title.as_str()).collect();
                println!("   {:?} on={} {:?} {} | {}", x.genre, x.on, x.sport, x.title, ways.join("; "));
            }
        }
    }
}
