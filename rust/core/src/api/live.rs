//! A shared XMLTV index, loaded only for Live TV. Return a bounded time window and share
//! schedules across SD/HD variants. Channel keys use Android's playlist uid and stream id.
use super::*;
use crate::guides::{attr, xmltv_ms};
use quick_xml::events::Event;
use std::io::{BufRead, BufReader, Read};

const LIVE: &str = "get_live_streams";
const HOUR: i64 = 3_600_000;
type Programme = (i64, i64, String);

#[derive(Default)]
pub(super) struct Guide(Mutex<HashMap<String, Listing>>);

#[derive(Default)]
struct Listing {
    lists: Vec<(PathBuf, SystemTime)>,
    guides: Vec<(PathBuf, SystemTime)>,
    stations: Vec<Value>,
    categories: HashMap<String, String>,
    schedules: HashMap<String, Vec<Programme>>,
    aliases: HashMap<String, String>,
}

fn rows(path: Option<PathBuf>) -> Vec<Value> {
    path.and_then(|p| std::fs::File::open(p).ok())
        .and_then(|f| serde_json::from_reader(BufReader::new(f)).ok())
        .unwrap_or_default()
}

impl Listing {
    fn refresh(&mut self, core: &Core, source: &str) {
        let file = |action| core.provider.file(source, action);
        let paths = [
            file(LIVE),
            file("get_live_categories"),
            file(crate::provider::GUIDE),
            core.guides.file(source),
        ];
        // Event lists can change far more frequently than the much larger XMLTV files.
        let versions = |paths: &[Option<PathBuf>]| {
            paths
                .iter()
                .flatten()
                .filter_map(|p| Some((p.clone(), p.metadata().ok()?.modified().ok()?)))
                .collect::<Vec<_>>()
        };
        let lists = versions(&paths[..2]);
        if lists != self.lists {
            self.lists = lists;
            self.stations = rows(paths[0].clone());
            self.categories = rows(paths[1].clone())
                .iter()
                .map(|v| (text(&v["category_id"]), text(&v["category_name"])))
                .collect();
        }
        let guides = versions(&paths[2..]);
        if guides == self.guides {
            return;
        }
        self.guides = guides;
        self.aliases.clear();
        self.schedules.clear();
        for path in paths[2..].iter().flatten() {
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
    pub(super) fn window(&self, core: &Core, query: &HashMap<String, String>) -> Value {
        let now = now_ms();
        let from = query
            .get("from")
            .and_then(|s| s.parse().ok())
            .unwrap_or(now)
            .clamp(now - 24 * HOUR, now + 72 * HOUR);
        let until = from + 8 * HOUR;
        let (playlists, channel_marks) = core.link.synced(|s| {
            let marks = s
                .shared
                .iter()
                .filter(|((kind, _), _)| kind == "cm")
                .map(|((_, key), value)| (key.clone(), value.clone()))
                .collect::<HashMap<_, _>>();
            (s.playlists.clone(), marks)
        });
        let mut cache = self.0.lock().unwrap();
        let mut channels = Vec::new();
        let mut schedules = Vec::new();
        let mut active = HashSet::new();
        for (uid, p) in playlists {
            if p["kind"] != "XTREAM" || p["enabled"] == false {
                continue;
            }
            let source =
                crate::provider::source_key("XTREAM", &text(&p["url"]), &text(&p["username"]));
            active.insert(source.clone());
            let listing = cache.entry(source.clone()).or_default();
            listing.refresh(core, &source);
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
                let guide = listing.schedules.get_key_value(&epg).or_else(|| {
                    listing
                        .schedules
                        .get_key_value(listing.aliases.get(&name.to_lowercase())?)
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
                channels.push(json!({"key":key,"name":marks["n"].as_str().unwrap_or(&name),"category":category,
                    "logo":logo,"favourite":marks["f"]==true,"schedule":schedule}));
            }
        }
        cache.retain(|k, _| active.contains(k));
        let mut response = json!({"from":from,"until":until});
        response["channels"] = Value::Array(channels);
        response["schedules"] = Value::Array(schedules);
        response
    }
}

pub(super) fn direct(core: &Core, key: &str) -> Option<String> {
    let (uid, id) = key.strip_prefix("live|")?.split_once('|')?;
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
