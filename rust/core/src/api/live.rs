//! A shared XMLTV index, loaded only for Live TV. Return a bounded time window and share
//! schedules across SD/HD variants. Channel keys use Android's playlist uid and stream id.
use super::*;
use crate::guides::{attr, xmltv_ms};
use jasktv_engine::live::{channels::Row, names};
use quick_xml::events::Event;
use std::io::{BufRead, BufReader, Read};

const LIVE: &str = "get_live_streams";
const HOUR: i64 = 3_600_000;
pub(super) type Programme = (i64, i64, String);

#[derive(Default)]
pub(super) struct Guide {
    listings: Arc<Mutex<HashMap<String, Listing>>>,
    // Only one XMLTV parse at a time, even with multiple playlists.
    loading: Arc<AtomicBool>,
}

#[derive(Default)]
struct Listing {
    lists: Vec<(PathBuf, SystemTime)>,
    guides: Vec<(PathBuf, SystemTime)>,
    guide_pending: bool,
    stations: Vec<Value>,
    categories: HashMap<String, String>,
    schedules: Arc<HashMap<String, Vec<Programme>>>,
    aliases: HashMap<String, String>,
    normalized_aliases: HashMap<String, String>,
}

fn rows(path: Option<PathBuf>) -> Vec<Value> {
    path.and_then(|p| std::fs::File::open(p).ok())
        .and_then(|f| serde_json::from_reader(BufReader::new(f)).ok())
        .unwrap_or_default()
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
            self.stations = rows(paths[0].clone());
            self.categories = rows(paths[1].clone())
                .iter()
                .map(|v| (text(&v["category_id"]), text(&v["category_name"])))
                .collect();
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
        for v in &self.stations {
            let id = text(&v["stream_id"]);
            let key = format!("{uid}|{id}");
            let mark = marks.get(&key).unwrap_or(&Value::Null);
            let category = text(&v["category_id"]);
            let adult = text(&v["is_adult"]) == "1";
            if !playable(&id, xtream) || mark["h"] == true || adult || unseen.contains(&category) {
                continue;
            }
            let category = self.categories.get(&category).cloned().unwrap_or_default();
            let name = text(&v["name"]);
            // The provider's own id, then the guide that lists this very name (core's network guide does).
            let mut guides = vec![text(&v["epg_channel_id"])];
            guides.extend(self.aliases.get(&name.to_lowercase()).cloned());
            guides.retain(|g| !g.is_empty());
            out.push(Row {
                id: key,
                name: mark["n"].as_str().map_or(name, str::to_string),
                category,
                guides,
                logo: v["stream_icon"].as_str().filter(|s| s.starts_with("http")).map(str::to_string),
                archive_days: if num(&v["tv_archive"]) == 1 { num(&v["tv_archive_duration"]).clamp(1, 30) as u32 } else { 0 },
            });
        }
    }

    fn read_guides(&mut self, paths: &[(PathBuf, SystemTime)]) {
        let mut schedules: HashMap<String, Vec<Programme>> = HashMap::new();
        for (path, _) in paths {
            // Keep the provider's schedule when the supplementary guide has the same id.
            let mut programmes = HashMap::new();
            if self.read_xml(path, &mut programmes).is_ok() {
                for (id, mut list) in programmes {
                    list.sort_unstable();
                    list.dedup_by_key(|p| p.0);
                    schedules.entry(id).or_insert(list);
                }
            }
        }
        self.schedules = Arc::new(schedules);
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
            (s.playlists.clone(), marks, saved, regions)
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
            guide_loading |= self.refresh_guide(core, &source, listing);
            stale |= core.provider.file(&source, LIVE).is_none() && !listing.stations.is_empty();
            // Partial event-slot refreshes live in Deltas until the next full list.
            let changes = renamed(core, &source);
            let slots: HashMap<_, _> = changes.iter().map(|v| (text(&v["stream_id"]), v)).collect();
            let mut ids = HashMap::new();
            for station in &listing.stations {
                let id = text(&station["stream_id"]);
                if !playable(&id, p["kind"] == "XTREAM") {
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
                let guide = listing
                    .schedules
                    .get_key_value(&epg)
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
                channels.push(json!({"key":key,"name":marks["n"].as_str().or_else(|| saved.map(|(_, label)| label.as_str()).filter(|label| !label.is_empty())).unwrap_or(&name),"category":category,
                    "logo":logo,"favourite":marks["f"]==true,"saved_order":saved.map(|(order, _)| order),"schedule":schedule}));
                if let (Some(row), Some(of)) = (channels.last_mut(), of.get(key.as_str())) {
                    row["group"] = json!(of);
                }
            }
        }
        cache.retain(|k, _| active.contains(k));
        let mut response = json!({"from":from,"until":until,"stale":stale,"preferred_regions":preferred_regions,"guide_loading":guide_loading,"sorting":sorting,"groups":groups});
        response["channels"] = Value::Array(channels);
        response["schedules"] = Value::Array(schedules);
        response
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
    let playlists = core.link.synced(|s| s.playlists.clone());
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
                    renamed: renamed(core, &source)
                        .iter()
                        .map(|v| (format!("{uid}|{}", text(&v["stream_id"])), text(&v["name"])))
                        .collect(),
                }
            })
            .collect();
        (out, loading)
    }

    /// Every stream of every playlist, for sorting into channels.
    pub(super) fn rows(&self, core: &Core, marks: &HashMap<String, Value>, hidden: &[String]) -> Vec<Row> {
        let cache = self.listings.lock().unwrap();
        let mut out = Vec::new();
        for (uid, source) in sources(core) {
            if let Some(listing) = cache.get(&source) {
                let xtream = core.link.synced(|s| s.playlists.get(&uid).is_some_and(|p| p["kind"] == "XTREAM"));
                listing.rows(&uid, xtream, marks, hidden, &mut out);
            }
        }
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

    /// One station's synthesised entry (an M3U direct URL, a Stalker's portal cmd), by stream id.
    fn station(&self, source: &str, id: &str) -> Option<Value> {
        let listings = self.listings.lock().unwrap();
        let listing = listings.get(source)?;
        listing
            .stations
            .iter()
            .find(|s| text_station(s) == id)
            .cloned()
    }
}

fn text_station(v: &Value) -> String {
    v["stream_id"].as_str().unwrap_or("").to_string()
}

pub(super) fn direct(core: &Core, key: &str) -> Option<String> {
    let (uid, id) = key.strip_prefix("live|")?.split_once('|')?;
    // M3U entries carry their playable URL; Stalker entries carry a cmd the portal resolves now.
    // (Live lists for both are synthesised in provider.rs; Xtream builds its URL below.)
    if let Some(kind) = core.link.synced(|s| {
        s.playlists
            .get(uid)
            .and_then(|p| p["kind"].as_str().map(str::to_string))
    }) {
        if kind == "M3U" || kind == "STALKER" {
            // Copy what resolving needs, then let the lock go: a Stalker create_link is network IO.
            let copied = core.link.synced(|s| {
                let p = s.playlists.get(uid)?;
                if p["enabled"] == false {
                    return None;
                }
                Some((
                    text_station_p(p, "url").to_string(),
                    text_station_p(p, "username").to_string(),
                    text_station_p(p, "macAddress").to_string(),
                    text_station_p(p, "userAgent").to_string(),
                ))
            })?;
            let source = crate::provider::source_key(&kind, &copied.0, &copied.1);
            let entry = core.api.live.station(&source, id)?;
            if kind == "M3U" {
                return entry["url"]
                    .as_str()
                    .filter(|u| !u.is_empty())
                    .map(str::to_string);
            }
            let cmd = entry["cmd"].as_str().filter(|c| !c.is_empty())?;
            return core
                .provider
                .stalker_link(&copied.0, &copied.2, &copied.3, cmd);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_categories_match_as_either_app_saves_them() {
        let hide = |h: &str| is_hidden("UK| NEWS ᴴᴰ", &[h.to_string()]);
        assert!(hide("UK| NEWS ᴴᴰ") && hide("news") && hide("UK:news"));
        assert!(!hide("US:news") && !hide("newsround"));
        assert!(!is_hidden("UK| NEWS ᴴᴰ", &[]));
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
            stations: rows(Some(dir.join("get_live_streams.json"))),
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
            let here: Vec<_> = all.channels.iter().filter(|c| c.region == region).collect();
            let listed = here.iter().filter(|c| c.guides.iter().any(|g| l.schedules.contains_key(g))).count();
            let regions = [region.to_string()];
            let t = std::time::Instant::now();
            let find = Finder::new(&all, |g| l.schedules.get(g).map(Vec::as_slice), &regions, now_ms(), &mut titles);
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
