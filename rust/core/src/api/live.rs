//! A shared XMLTV index, loaded only for Live TV. Return a bounded time window and share
//! schedules across SD/HD variants. Channel keys use Android's playlist uid and stream id.
use super::channels::{self, re, Class, Kind};
use super::*;
use crate::guides::{attr, xmltv_ms};
use quick_xml::events::Event;
use std::io::{BufRead, BufReader, Read};

const LIVE: &str = "get_live_streams";
const HOUR: i64 = 3_600_000;
type Programme = (i64, i64, String);

#[derive(Default)]
pub(super) struct Guide {
    listings: Arc<Mutex<HashMap<String, Listing>>>,
    // Only one XMLTV parse at a time, even with multiple playlists.
    loading: Arc<AtomicBool>,
    // What each "name, category" is (channels.rs), worked out once: a list is tens of thousands of names.
    known: Mutex<HashMap<String, Arc<Known>>>,
    // Every stream with its class, and the guide's sport: for Live TV's Sport and TV pages.
    survey: Mutex<Option<(i64, u64, Arc<Survey>)>>,
    // Each playlist's server clock against UTC, in minutes: catch-up addresses use the server's own time.
    clocks: Mutex<HashMap<String, i64>>,
}

pub(super) struct Known { class: Class, folded: String }

/// One stream of a playlist. `days`: how long its catch-up goes back.
pub(super) struct Station { pub key: String, pub name: String, pub category: String, pub known: Arc<Known>, days: i64, guide: Option<usize> }

impl Station {
    pub fn class(&self) -> &Class { &self.known.class }
    pub fn folded(&self) -> &str { &self.known.folded }
}

/// A programme that may be sport, and the streams (by index) that carry it.
pub(super) struct Airing { pub start: i64, pub end: i64, pub folded: String, pub replay: bool, pub stations: Arc<Vec<usize>> }

pub(super) struct Survey { pub stations: Vec<Station>, pub airings: Vec<Airing>, schedules: Vec<Vec<Programme>>, saved: HashMap<String, i64>, regions: Vec<String> }

#[derive(Default)]
struct Listing {
    lists: Vec<(PathBuf, SystemTime)>,
    guides: Vec<(PathBuf, SystemTime)>,
    guide_pending: bool,
    stations: Vec<Value>,
    categories: HashMap<String, String>,
    schedules: HashMap<String, Vec<Programme>>,
    aliases: HashMap<String, String>,
    normalized_aliases: HashMap<String, String>,
}

fn rows(path: Option<PathBuf>) -> Vec<Value> {
    path.and_then(|p| std::fs::File::open(p).ok())
        .and_then(|f| serde_json::from_reader(BufReader::new(f)).ok())
        .unwrap_or_default()
}

fn versions(paths: &[Option<PathBuf>]) -> Vec<(PathBuf, SystemTime)> {
    paths.iter().flatten()
        .filter_map(|p| Some((p.clone(), p.metadata().ok()?.modified().ok()?)))
        .collect()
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
            self.stations = rows(paths[0].clone());
            self.categories = rows(paths[1].clone()).iter()
                .map(|v| (text(&v["category_id"]), text(&v["category_name"]))).collect();
        }
    }

    /// The schedule of a station: by its guide id, else by its name.
    fn guide(&self, epg: &String, name: &str) -> Option<(&String, &Vec<Programme>)> {
        self.schedules.get_key_value(epg)
            .or_else(|| self.schedules.get_key_value(self.aliases.get(&name.to_lowercase())?))
            .or_else(|| self.schedules.get_key_value(self.normalized_aliases.get(&crate::guides::key(name))?))
    }

    fn read_guides(&mut self, paths: &[(PathBuf, SystemTime)]) {
        for (path, _) in paths {
            // Keep the provider's schedule when the supplementary guide has the same id.
            let mut programmes = HashMap::new();
            if self.read_xml(path, &mut programmes).is_ok() {
                for (id, mut list) in programmes {
                    list.sort_unstable();
                    list.dedup_by_key(|p| p.0);
                    self.schedules.entry(id).or_insert(list);
                }
            }
        }
    }

    fn read_xml(
        &mut self,
        path: &PathBuf,
        out: &mut HashMap<String, Vec<Programme>>,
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
        let now = now_ms();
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
                        field = Some(false);
                        value.clear();
                    }
                    b"title" if programme.is_some() => {
                        field = Some(true);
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
                    b"programme" => programme = None,
                    b"display-name" | b"title" => match field.take() {
                        Some(true) if !value.is_empty() => {
                            if let Some((id, start, end)) = programme.take() {
                                out.entry(id).or_default().push((
                                    start,
                                    end,
                                    std::mem::take(&mut value),
                                ));
                            }
                        }
                        Some(false) if !value.is_empty() => {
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
                                self.normalized_aliases.entry(normalized)
                                    .and_modify(|id| { if *id != channel { id.clear(); } })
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
    /// Return station lists immediately while a large guide is parsed on a background thread.
    /// Install the completed snapshot as one operation and keep previous programmes during refresh.
    fn refresh_guide(&self, core: &Core, source: &str, listing: &mut Listing) -> bool {
        let paths = versions(&[
            core.provider.cached_file(source, crate::provider::GUIDE),
            core.guides.file(source),
        ]);
        if paths.is_empty() || paths == listing.guides { return false; }
        if listing.guide_pending || self.loading.swap(true, Ordering::AcqRel) { return true; }
        listing.guide_pending = true;
        let listings = self.listings.clone();
        let loading = self.loading.clone();
        let source = source.to_string();
        let worker = std::thread::Builder::new().name("jasktv-live-guide".into()).spawn(move || {
            let mut parsed = Listing::default();
            parsed.read_guides(&paths);
            if let Some(listing) = listings.lock().unwrap().get_mut(&source) {
                // An empty or failed download should not replace a working guide.
                if !parsed.schedules.is_empty() || listing.schedules.is_empty() {
                    listing.aliases = parsed.aliases;
                    listing.normalized_aliases = parsed.normalized_aliases;
                    listing.schedules = parsed.schedules;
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

    pub(super) fn window(&self, core: &Core, query: &HashMap<String, String>) -> Value {
        let now = now_ms();
        let from = query
            .get("from")
            .and_then(|s| s.parse().ok())
            .unwrap_or(now)
            .clamp(now - 24 * HOUR, now + 72 * HOUR);
        let until = from + 8 * HOUR;
        let (playlists, channel_marks, saved_tv, preferred_regions) = core.link.synced(|s| {
            let marks = s
                .shared
                .iter()
                .filter(|((kind, _), _)| kind == "cm")
                .map(|((_, key), value)| (key.clone(), value.clone()))
                .collect::<HashMap<_, _>>();
            // My TV uses saved channel identities, independently of the old favourite mark.
            // Rune currently uses the main profile, as it does for watch positions.
            let saved = s.shared.iter().filter_map(|((kind, key), value)| {
                if kind != "tv" || !key.starts_with("main|") { return None; }
                let source = value["s"].as_str()?;
                let stream = value["id"].as_str()?;
                Some((format!("{source}|{stream}"), (value["i"].as_i64().unwrap_or(0), text(&value["l"]))))
            }).collect::<HashMap<_, _>>();
            let regions: Vec<String> = s.settings.get("liveRegions").and_then(|value| {
                if let Some(text) = value.as_str() { serde_json::from_str(text).ok() }
                else { serde_json::from_value(value.clone()).ok() }
            }).unwrap_or_default();
            (s.playlists.clone(), marks, saved, regions)
        });
        let mut cache = self.listings.lock().unwrap();
        let mut channels = Vec::new();
        let mut cards: Vec<Card> = Vec::new();
        let mut card_index: HashMap<String, usize> = HashMap::new();
        let mut schedules = Vec::new();
        let mut active = HashSet::new();
        let mut stale = false;
        let mut guide_loading = false;
        for (uid, p) in playlists {
            if !matches!(p["kind"].as_str(), Some("XTREAM" | "M3U" | "STALKER")) || p["enabled"] == false {
                continue;
            }
            let source =
                crate::provider::source_key(p["kind"].as_str().unwrap_or(""), &text(&p["url"]), &text(&p["username"]));
            active.insert(source.clone());
            let listing = cache.entry(source.clone()).or_default();
            listing.refresh_lists(core, &source);
            guide_loading |= self.refresh_guide(core, &source, listing);
            stale |= core.provider.file(&source, LIVE).is_none() && !listing.stations.is_empty();
            // Partial event-slot refreshes live in Deltas until the next full list.
            let changes = core
                .provider
                .deltas
                .as_ref()
                .and_then(|d| d.since(&source, LIVE, d.indexed(&source, LIVE)?))
                .and_then(|(json, _, _)| serde_json::from_str::<Vec<Value>>(&json).ok())
                .unwrap_or_default();
            let slots: HashMap<_, _> = changes.iter().map(|v| (text(&v["stream_id"]), v)).collect();
            let mut ids = HashMap::new();
            for station in &listing.stations {
                let id = text(&station["stream_id"]);
                if id.parse::<u64>().is_err() {
                    continue;
                }
                let v = slots.get(&id).copied().unwrap_or(station);
                let key = format!("{uid}|{id}");
                let marks = channel_marks.get(&key).unwrap_or(&Value::Null);
                if marks["h"] == true {
                    continue;
                }
                let name = text(&v["name"]);
                let epg = text(&v["epg_channel_id"]);
                let schedule = listing.guide(&epg, &name).map(|(k, list)| {
                    *ids.entry(k).or_insert_with(|| {
                        let first = list.partition_point(|p| p.0 < from).saturating_sub(1);
                        schedules.push(json!(list[first..]
                            .iter()
                            .take_while(|p| p.0 < until)
                            .filter(|p| p.1 > from)
                            .collect::<Vec<_>>()));
                        schedules.len() - 1
                    })
                });
                let category = listing
                    .categories
                    .get(&text(&v["category_id"]))
                    .map(String::as_str)
                    .unwrap_or("Other");
                let logo = v["stream_icon"]
                    .as_str()
                    .filter(|s| s.starts_with("https://") || s.starts_with("http://"));
                let saved = saved_tv.get(&key);
                let known = self.known(&name, category);
                let class = &known.class;
                let card = (class.kind == Kind::Channel).then(|| {
                    let at = *card_index.entry(class.key.clone()).or_insert_with(|| { cards.push(Card::new(class)); cards.len() - 1 });
                    cards[at].add(logo);
                    at
                });
                let kind = match class.kind { Kind::Channel => None, Kind::Slot => Some("slot"), Kind::Loop => Some("loop"), Kind::Header => Some("header") };
                channels.push(json!({"key":key,"name":marks["n"].as_str().or_else(|| saved.map(|(_, label)| label.as_str()).filter(|label| !label.is_empty())).unwrap_or(&name),"category":category,
                    "logo":logo,"favourite":marks["f"]==true,"saved_order":saved.map(|(order, _)| order),"schedule":schedule,
                    "card":card,"kind":kind,"quality":class.quality,"days":archive_days(v)}));
            }
        }
        cache.retain(|k, _| active.contains(k));
        let mut response = json!({"from":from,"until":until,"stale":stale,"preferred_regions":preferred_regions,"guide_loading":guide_loading});
        // A picture many channels share is the provider's placeholder or a network's, not this channel's.
        let mut shared: HashMap<String, u32> = HashMap::new();
        for c in &cards { if let Some(l) = c.logo() { *shared.entry(l.to_string()).or_default() += 1; } }
        response["cards"] = cards.iter().map(|c| c.json(&shared)).collect();
        response["channels"] = Value::Array(channels);
        response["schedules"] = Value::Array(schedules);
        response
    }
}

/// A channel with all its copies, as Live TV shows it.
struct Card { class: Class, logos: Vec<(String, u32)> }

impl Card {
    fn new(class: &Class) -> Self { Card { class: class.clone(), logos: Vec::new() } }
    fn add(&mut self, logo: Option<&str>) {
        let Some(logo) = logo else { return };
        match self.logos.iter_mut().find(|l| l.0 == logo) { Some(l) => l.1 += 1, None => self.logos.push((logo.to_string(), 1)) }
    }
    fn logo(&self) -> Option<&str> { self.logos.iter().rev().max_by_key(|l| l.1).map(|l| l.0.as_str()) }
    fn json(&self, shared: &HashMap<String, u32>) -> Value {
        let c = &self.class;
        let logo = self.logo().filter(|l| shared.get(*l).is_none_or(|n| *n <= 4));
        json!({ "key": c.key, "name": c.name, "region": c.region, "genre": c.genre, "service": c.service, "logo": logo, "main": main_rank(c) })
    }
}

/// A country's main channels, in the order people know them. The keys are `channels::key` of the name.
fn main_rank(c: &Class) -> Option<usize> {
    const MAIN: [(&str, &[&str]); 5] = [
        ("GB", &["bbc1", "bbc2", "itv1", "channel4", "channel5", "bbc3", "bbc4", "itv2", "itv3", "itv4", "e4", "more4", "film4", "sky1", "skyatlantic"]),
        ("AU", &["abctv", "abc", "seven", "7", "channel7", "channel9", "9", "nine", "channel10", "10", "ten", "sbs", "sbsviceland", "7mate", "72", "9gem", "9go", "10bold", "10peach"]),
        ("US", &["abc", "cbs", "nbc", "fox", "cw", "pbs", "hbo", "amc", "fx", "tnt", "tbs", "usanetwork", "comedycentral", "discoverychannel"]),
        ("NZ", &["tvnz1", "tvnz2", "three", "3", "bravo", "duke", "skysport1"]),
        ("CA", &["cbc", "ctv", "global", "citytv", "ctv2", "tsn1", "sportsnet"]),
    ];
    let name = c.key.split_once(':')?.1;
    let name = match name { "itv" => "itv1", "ch4" | "c4" => "channel4", "ch5" | "5" => "channel5", "ch7" => "channel7", "ch9" => "channel9", "ch10" => "channel10", n => n };
    MAIN.iter().find(|m| m.0 == c.region)?.1.iter().position(|k| *k == name)
}

fn archive_days(v: &Value) -> i64 {
    let n = |k: &str| v[k].as_i64().or_else(|| v[k].as_str().and_then(|s| s.parse().ok())).unwrap_or(0);
    if n("tv_archive") == 1 { n("tv_archive_duration").clamp(1, 30) } else { 0 }
}

impl Guide {
    fn known(&self, name: &str, category: &str) -> Arc<Known> {
        let at = format!("{name}\u{1f}{category}");
        if let Some(k) = self.known.lock().unwrap().get(&at) { return k.clone(); }
        let k = Arc::new(Known { class: channels::classify(name, category), folded: super::sports::fold(name) });
        let mut known = self.known.lock().unwrap();
        // Event slots are renamed all day; the names gone by don't pile up.
        if known.len() > 200_000 { known.clear(); }
        known.insert(at, k.clone());
        k
    }

    /// Every stream the account can see, with what it is, and the guide's sport. Kept a minute: slots are renamed all day.
    pub(super) fn survey(&self, core: &Core) -> Arc<Survey> {
        use std::hash::{Hash, Hasher};
        let now = now_ms();
        let (playlists, hidden, saved, regions) = core.link.synced(|s| {
            let hidden: HashSet<String> = s.shared.iter().filter(|((c, _), v)| c == "cm" && v["h"] == true).map(|((_, k), _)| k.clone()).collect();
            let saved: HashMap<String, i64> = s.shared.iter().filter(|((c, k), _)| c == "tv" && k.starts_with("main|"))
                .filter_map(|(_, v)| Some((format!("{}|{}", v["s"].as_str()?, v["id"].as_str()?), v["i"].as_i64().unwrap_or(0)))).collect();
            (s.playlists.clone(), hidden, saved, s.settings.get("liveRegions").cloned())
        });
        let regions: Vec<String> = regions.and_then(|v| match v { Value::String(t) => serde_json::from_str(&t).ok(), v => serde_json::from_value(v).ok() }).unwrap_or_default();
        let mut cache = self.listings.lock().unwrap();
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        let mut order = Vec::new();
        for (uid, p) in &playlists {
            if !matches!(p["kind"].as_str(), Some("XTREAM" | "M3U" | "STALKER")) || p["enabled"] == false { continue; }
            let source = crate::provider::source_key(p["kind"].as_str().unwrap_or(""), &text(&p["url"]), &text(&p["username"]));
            let listing = cache.entry(source.clone()).or_default();
            listing.refresh_lists(core, &source);
            self.refresh_guide(core, &source, listing);
            (uid, &listing.lists, &listing.guides).hash(&mut hash);
            order.push((uid.clone(), source));
        }
        (hidden.len(), saved.len(), &regions).hash(&mut hash);
        let version = hash.finish();
        if let Some((at, v, held)) = &*self.survey.lock().unwrap() { if *v == version && now - at < 60_000 { return held.clone(); } }
        let mut out = Survey { stations: Vec::new(), airings: Vec::new(), schedules: Vec::new(), saved, regions };
        let mut carried: Vec<Vec<usize>> = Vec::new();
        for (uid, source) in &order {
            let listing = &cache[source];
            let changes = core.provider.deltas.as_ref().and_then(|d| d.since(source, LIVE, d.indexed(source, LIVE)?))
                .and_then(|(json, _, _)| serde_json::from_str::<Vec<Value>>(&json).ok()).unwrap_or_default();
            let slots: HashMap<_, _> = changes.iter().map(|v| (text(&v["stream_id"]), v)).collect();
            let mut ids: HashMap<&String, usize> = HashMap::new();
            for station in &listing.stations {
                let id = text(&station["stream_id"]);
                let key = format!("{uid}|{id}");
                if id.parse::<u64>().is_err() || hidden.contains(&key) { continue; }
                let v = slots.get(&id).copied().unwrap_or(station);
                let name = text(&v["name"]);
                let category = listing.categories.get(&text(&v["category_id"])).cloned().unwrap_or_else(|| "Other".into());
                let known = self.known(&name, &category);
                if known.class.kind == Kind::Header { continue; }
                let guide = listing.guide(&text(&v["epg_channel_id"]), &name).map(|(k, list)| *ids.entry(k).or_insert_with(|| {
                    out.schedules.push(list.clone());
                    carried.push(Vec::new());
                    carried.len() - 1
                }));
                if let Some(g) = guide { if known.class.kind == Kind::Channel { carried[g].push(out.stations.len()); } }
                out.stations.push(Station { key, name, category, known, days: archive_days(v), guide });
            }
        }
        drop(cache);
        for (list, on) in out.schedules.iter().zip(carried) {
            if on.is_empty() { continue; }
            let on = Arc::new(on);
            for (start, end, title) in list.iter().filter(|p| p.1 > now - HOUR) {
                let folded = super::sports::fold(title);
                if !super::sports::maybe_sport(&folded) { continue; }
                out.airings.push(Airing { start: *start, end: *end, replay: super::sports::replay(title), folded, stations: on.clone() });
            }
        }
        let out = Arc::new(out);
        *self.survey.lock().unwrap() = Some((now, version, out.clone()));
        out
    }

    /// One station's synthesised entry (an M3U direct URL, a Stalker's portal cmd), by stream id.
    fn station(&self, source: &str, id: &str) -> Option<Value> {
        let listings = self.listings.lock().unwrap();
        let listing = listings.get(source)?;
        listing.stations.iter().find(|s| text_station(s) == id).cloned()
    }
}

fn text_station(v: &Value) -> String { v["stream_id"].as_str().unwrap_or("").to_string() }

pub(super) fn direct(core: &Core, key: &str) -> Option<String> {
    let (uid, id) = key.strip_prefix("live|")?.split_once('|')?;
    // M3U entries carry their playable URL; Stalker entries carry a cmd the portal resolves now.
    // (Live lists for both are synthesised in provider.rs; Xtream builds its URL below.)
    if let Some(kind) = core.link.synced(|s| s.playlists.get(uid).and_then(|p| p["kind"].as_str().map(str::to_string))) {
        if kind == "M3U" || kind == "STALKER" {
            // Copy what resolving needs, then let the lock go: a Stalker create_link is network IO.
            let copied = core.link.synced(|s| {
                let p = s.playlists.get(uid)?;
                if p["enabled"] == false { return None; }
                Some((text_station_p(p, "url").to_string(), text_station_p(p, "username").to_string(),
                    text_station_p(p, "macAddress").to_string(), text_station_p(p, "userAgent").to_string()))
            })?;
            let source = crate::provider::source_key(&kind, &copied.0, &copied.1);
            let entry = core.api.live.station(&source, id)?;
            if kind == "M3U" {
                return entry["url"].as_str().filter(|u| !u.is_empty()).map(str::to_string);
            }
            let cmd = entry["cmd"].as_str().filter(|c| !c.is_empty())?;
            return core.provider.stalker_link(&copied.0, &copied.2, &copied.3, cmd);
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

fn text_station_p<'a>(p: &'a Value, k: &str) -> &'a str { p.get(k).and_then(Value::as_str).unwrap_or("") }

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

// ---- what's on ---------------------------------------------------------------------------------------------------------

/// Hours from UTC in a country's evening, near enough to say what was on last night (summer time not counted).
fn region_hours(region: &str) -> f64 {
    match region { "GB" | "IE" | "PT" => 0.0, "US" | "CA" => -5.0, "BR" | "AR" => -3.0, "AU" => 10.0, "NZ" => 12.0, "IN" => 5.5, "PK" => 5.0, "GR" | "RO" | "FI" | "ZA" => 2.0, "TR" => 3.0, _ => 1.0 }
}

/// A guide's title without what isn't the title: "Film: Heat (1995)" is "Heat", 1995.
fn bare_title(title: &str) -> (String, Option<i64>) {
    let plain = channels::plain(title);
    let year = re!(r"\((19\d\d|20\d\d)\)").captures(&plain).and_then(|m| m[1].parse().ok());
    let t = re!(r"(?i)^\s*(film|movie|live|new)\s*:\s*").replace(&plain, "");
    let t = re!(r"(?i)\s*(\((19|20)\d\d\)|\[[^\]]*\]|\(new\)|\bnew$)\s*").replace_all(&t, " ");
    (t.trim().to_string(), year)
}

/// The user's own catalogue by title. A title two films share says nothing without its year.
struct Titles { films: HashMap<String, Vec<i64>>, shows: HashMap<String, Vec<i64>> }

impl Titles {
    fn new(ix: &Index) -> Self {
        let by = |all: &HashMap<i64, Info>| {
            let mut out: HashMap<String, Vec<i64>> = HashMap::new();
            for (id, i) in all { out.entry(super::sports::fold(&i.title)).or_default().push(*id); }
            out
        };
        Titles { films: by(&ix.movies), shows: by(&ix.tv) }
    }
    fn find(&self, ix: &Index, title: &str, year: Option<i64>, film: bool) -> Option<Value> {
        let all = if film { &ix.movies } else { &ix.tv };
        let ids = (if film { &self.films } else { &self.shows }).get(&super::sports::fold(title))?;
        let id = match year { Some(y) => ids.iter().find(|id| all[id].year.is_some_and(|x| (x - y).abs() <= 1))?, None if ids.len() == 1 => &ids[0], None => return None };
        let i = &all[id];
        let playable = if film { ix.films.contains_key(id) } else { ix.shows.contains_key(id) };
        Some(json!({ "id": id, "title": i.title, "year": i.year, "poster": i.poster, "backdrop": i.backdrop, "rating": i.rating, "have": playable }))
    }
}

/// GET /api/live/tv: pictures for what the guide lists (from the user's own catalogue, by title), last night's
/// programmes that can still be played, and the 24/7 channels. Programme times come with /api/live.
pub(super) fn tv(core: &Core) -> Value {
    let now = now_ms();
    let survey = core.api.live.survey(core);
    let index = core.api.index();
    let titles = index.as_ref().map(|ix| Titles::new(ix));
    let look = |title: &str, film: Option<bool>| -> (Value, Value) {
        let (Some(ix), Some(t)) = (&index, &titles) else { return (Value::Null, Value::Null) };
        let (bare, year) = bare_title(title);
        (if film != Some(false) { json!(t.find(ix, &bare, year, true)) } else { Value::Null }, if film != Some(true) { json!(t.find(ix, &bare, year, false)) } else { Value::Null })
    };
    let wanted = |s: &Station| s.class().kind == Kind::Channel && (survey.saved.contains_key(&s.key) || survey.regions.is_empty() || survey.regions.contains(&s.class().region));
    let mut art = serde_json::Map::new();
    let mut seen = HashSet::new();
    for s in survey.stations.iter().filter(|s| wanted(s)) {
        let Some(g) = s.guide.filter(|g| seen.insert(*g)) else { continue };
        for (start, end, title) in survey.schedules[g].iter().filter(|p| p.1 > now - HOUR && p.0 < now + 9 * HOUR) {
            if art.contains_key(title) { continue; }
            let (film, show) = look(title, (end - start < 70 * 60_000).then_some(false));
            if !film.is_null() || !show.is_null() { art.insert(title.clone(), json!([film, show])); }
        }
    }
    // Last night: the evening of the first country with anything to catch up on, from its best known channels.
    let mut countries: Vec<String> = survey.regions.clone();
    if countries.is_empty() { countries = vec!["GB".into(), "US".into(), "AU".into()]; }
    let mut past = json!({ "region": null, "days": 0, "items": [] });
    for region in countries {
        let offset = (region_hours(&region) * HOUR as f64) as i64;
        let local = now + offset;
        let midnight = local - local.rem_euclid(24 * HOUR);
        // Before noon there, last night is the one that just ended; after it, still that one.
        let (from, to) = (midnight - 7 * HOUR - offset, midnight + HOUR - offset);
        let mut best: HashMap<&str, &Station> = HashMap::new();
        for s in survey.stations.iter().filter(|s| s.class().region == region && s.class().kind == Kind::Channel && s.days > 0 && s.guide.is_some()) {
            let held = best.entry(s.class().key.as_str()).or_insert(s);
            // Full HD at most: an archive of a 4K stream is a lot to seek in.
            let rank = |s: &Station| if s.class().quality > 300 { 50 } else { s.class().quality };
            if rank(s) > rank(held) { *held = s; }
        }
        let mut found: Vec<(i64, i64, Value)> = Vec::new();
        for s in best.values() {
            let rank = if survey.saved.contains_key(&s.key) { 0 } else { match main_rank(s.class()) { Some(n) => 1 + n as i64, None => continue } };
            for (start, end, title) in survey.schedules[s.guide.unwrap()].iter().filter(|p| p.0 >= from && p.0 < to && p.1 <= now && p.1 - p.0 >= 25 * 60_000) {
                let (film, show) = look(title, Some(end - start >= 70 * 60_000));
                let info = if film.is_null() { if show.is_null() { look(title, Some(false)).1 } else { show } } else { film };
                let plain = info["backdrop"].is_null() as i64;
                found.push((plain * 100 + rank, *start, json!({ "title": bare_title(title).0, "start": start, "end": end, "channel": s.class().name, "key": s.key, "art": info["backdrop"], "poster": info["poster"] })));
            }
        }
        if found.is_empty() { continue; }
        found.sort_by_key(|f| (f.0, f.1));
        let mut names = HashSet::new();
        found.retain(|f| names.insert(f.2["title"].as_str().unwrap_or("").to_string()));
        past = json!({ "region": region, "days": best.values().map(|s| s.days).max().unwrap_or(0), "items": found.into_iter().take(16).map(|f| f.2).collect::<Vec<_>>() });
        break;
    }
    // 24/7 channels, best copy of each; those the catalogue has a picture for come first.
    let mut loops: Vec<(bool, Value)> = Vec::new();
    let mut named = HashSet::new();
    let mut streams: Vec<&Station> = survey.stations.iter().filter(|s| s.class().kind == Kind::Loop).collect();
    streams.sort_by_key(|s| std::cmp::Reverse(s.class().quality.min(300)));
    for s in streams {
        let name = s.class().name.clone();
        if name.is_empty() || !named.insert(super::sports::fold(&name)) { continue; }
        let (film, show) = look(&name, None);
        let info = if show.is_null() { film } else { show };
        loops.push((info["backdrop"].is_null(), json!({ "name": name, "key": s.key, "art": info["backdrop"], "poster": info["poster"] })));
    }
    loops.sort_by_key(|l| l.0);
    json!({ "art": art, "past": past, "loops": loops.into_iter().take(200).map(|l| l.1).collect::<Vec<_>>() })
}

/// A catch-up address: "past|uid|stream|start ms|minutes". The panel wants the start in its server's own time.
pub(super) fn past(core: &Core, key: &str) -> Option<(String, Option<String>)> {
    let mut parts = key.strip_prefix("past|")?.split('|');
    let (uid, id, start, minutes) = (parts.next()?, parts.next()?.parse::<u64>().ok()?, parts.next()?.parse::<i64>().ok()?, parts.next()?.parse::<i64>().ok()?);
    let (url, user, pass, agent) = core.link.synced(|s| {
        let p = s.playlists.get(uid)?;
        if p["enabled"] == false || p["kind"] != "XTREAM" { return None; }
        Some((p["url"].as_str()?.trim_end_matches('/').to_string(), crate::search::enc(p["username"].as_str()?), crate::search::enc(p["password"].as_str()?), text_station_p(p, "userAgent").to_string()))
    })?;
    let held = core.api.live.clocks.lock().unwrap().get(uid).copied();
    let offset = held.unwrap_or_else(|| {
        let ask = || -> Option<i64> {
            let ua = if agent.is_empty() { "jasktv-core" } else { &agent };
            let http = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout(Duration::from_secs(8)).user_agent(ua).build();
            let v: Value = http.get(&format!("{url}/player_api.php?username={user}&password={pass}")).call().ok()?.into_json().ok()?;
            let info = &v["server_info"];
            let at = info["timestamp_now"].as_i64().or_else(|| info["timestamp_now"].as_str()?.parse().ok())?;
            let m = re!(r"^(\d{4})-(\d\d)-(\d\d) (\d\d):(\d\d)").captures(info["time_now"].as_str()?)?.iter().skip(1).filter_map(|m| m?.as_str().parse::<i64>().ok()).collect::<Vec<_>>();
            let local = super::sports::days_from_civil(m[0], m[1], m[2]) * 1440 + m[3] * 60 + m[4];
            // To the quarter hour: the panel's clock may be a little off.
            Some(((local - at / 60) as f64 / 15.0).round() as i64 * 15)
        };
        let offset = ask().filter(|o| o.abs() <= 14 * 60);
        if let Some(o) = offset { core.api.live.clocks.lock().unwrap().insert(uid.to_string(), o); }
        offset.unwrap_or(0)
    });
    let local = start / 60_000 + offset;
    let (y, m, d) = super::sports::civil(local.div_euclid(1440));
    let at = local.rem_euclid(1440);
    Some((format!("{url}/timeshift/{user}/{pass}/{}/{y}-{m:02}-{d:02}:{:02}-{:02}/{id}.ts", minutes.clamp(1, 24 * 60), at / 60, at % 60), (!agent.is_empty()).then_some(agent)))
}

/// POST /api/live/mytv {cards: [card keys, in order]}: My TV as the picker left it. Only what changed is written.
pub(super) fn set_mytv(core: &Core, body: Option<&[u8]>) -> (u16, Value) {
    let Some(want) = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).and_then(|v| Some(v["cards"].as_array()?.iter().filter_map(|c| c.as_str().map(str::to_string)).collect::<Vec<_>>())) else {
        return (400, json!({ "error": "expected {cards}" }));
    };
    let survey = core.api.live.survey(core);
    let mut copies: HashMap<&str, Vec<&Station>> = HashMap::new();
    let mut card_of: HashMap<&str, &str> = HashMap::new();
    for s in survey.stations.iter().filter(|s| s.class().kind == Kind::Channel) {
        copies.entry(s.class().key.as_str()).or_default().push(s);
        card_of.insert(s.key.as_str(), s.class().key.as_str());
    }
    let held: Vec<(String, Value)> = core.link.synced(|s| s.shared.iter().filter(|((c, k), _)| c == "tv" && k.starts_with("main|")).map(|((_, k), v)| (k.clone(), v.clone())).collect());
    let mut kept = HashSet::new();
    let mut failed = None;
    for (record, value) in held {
        let stream = format!("{}|{}", value["s"].as_str().unwrap_or(""), value["id"].as_str().unwrap_or(""));
        // A channel of a playlist that isn't here now is left alone.
        let Some(card) = card_of.get(stream.as_str()) else { continue };
        match want.iter().position(|w| w == card).filter(|_| kept.insert(card.to_string())) {
            Some(i) if value["i"].as_i64() == Some(i as i64) => {}
            Some(i) => { let mut v = value; v["i"] = json!(i); if let Err(e) = core.link.put_record("tv", &record, v) { failed = Some(e); } }
            None => if let Err(e) = core.link.remove_and_share("tv", &record, |_| {}) { failed = Some(e); },
        }
    }
    for (i, card) in want.iter().enumerate().filter(|(_, c)| !kept.contains(*c)) {
        let Some(best) = copies.get(card.as_str()).and_then(|all| all.iter().max_by_key(|s| (s.guide.is_some(), s.class().quality.min(300)))) else { continue };
        let Some((uid, id)) = best.key.split_once('|') else { continue };
        if let Err(e) = core.link.put_record("tv", &format!("main|{card}"), json!({ "l": best.class().name, "s": uid, "id": id, "i": i })) { failed = Some(e); }
    }
    match failed { Some(e) => (400, json!({ "error": e })), None => (200, json!({ "ok": true })) }
}
