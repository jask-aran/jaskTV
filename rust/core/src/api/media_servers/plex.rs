//! Plex Media Server: library sections, timelines and scrobbles. Only movie and show sections are read.

use super::{address, agent, connection_current, connections, prefix, valid_item, valid_user, Catalog, Connection, Kind, ServerAdapter};
use crate::link::Link;
use crate::Core;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TAKE: u64 = 32 << 20;

#[derive(Clone, Debug, Default)]
struct ItemInfo {
    duration: i64,
    part: Option<String>,
}

#[derive(Default)]
struct Plex {
    info: Mutex<HashMap<(String, String), ItemInfo>>,
    reports: Reports,
}

#[derive(Clone, Default)]
struct Reports(Arc<Mutex<ReportState>>);

#[derive(Default)]
struct ReportState {
    entries: VecDeque<Report>,
    running: bool,
}

struct Report {
    connection: Connection,
    link: Option<Arc<Link>>,
    client_id: String,
    item: String,
    ms: i64,
    final_: bool,
    duration: i64,
}

struct Mapped {
    file: crate::media::MediaFile,
    info: ItemInfo,
    position: Option<(String, Value)>,
}

pub(super) fn adapter() -> Arc<dyn ServerAdapter> {
    Arc::new(Plex::default())
}

fn client_id(core: &Core) -> String {
    format!("jasktv-{}", core.link.installation_tag())
}

fn auth_headers(token: &str, client_id: &str) -> Vec<(String, String)> {
    vec![
        ("X-Plex-Token".into(), token.to_string()),
        ("X-Plex-Client-Identifier".into(), client_id.to_string()),
        ("X-Plex-Product".into(), "zedTV".into()),
        ("X-Plex-Version".into(), env!("CARGO_PKG_VERSION").into()),
    ]
}

fn headers_for(conn: &Connection, client_id: &str) -> Vec<(String, String)> {
    auth_headers(&conn.token, client_id)
}

fn http_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(401, _) => "Plex rejected the token.".into(),
        ureq::Error::Status(403, _) => "Plex refused that request.".into(),
        ureq::Error::Status(code, _) => format!("Plex answered with HTTP {code}."),
        ureq::Error::Transport(_) => "Couldn't reach Plex at that address.".into(),
    }
}

fn get_json_at(base: &str, token: &str, client_id: &str, path: &str) -> Result<Value, String> {
    let url = format!("{base}{path}");
    let mut req = agent().get(&url).set("Accept", "application/json");
    for (name, value) in auth_headers(token, client_id) {
        req = req.set(&name, &value);
    }
    let response = req.call().map_err(http_error)?;
    serde_json::from_reader(response.into_reader().take(TAKE)).map_err(|_| "Plex returned an unreadable response.".to_string())
}

fn fetch_pages(conn: &Connection, client_id: &str, path: &str, max_items: usize) -> Result<Vec<Value>, String> {
    let url = format!("{}{}", conn.base, path);
    let mut out = Vec::new();
    let mut start = 0usize;
    loop {
        let at = start.to_string();
        let mut req = agent()
            .get(&url)
            .set("Accept", "application/json")
            .set("X-Plex-Container-Start", &at)
            .set("X-Plex-Container-Size", "200");
        for (name, value) in headers_for(conn, client_id) {
            req = req.set(&name, &value);
        }
        let response = req.call().map_err(http_error)?;
        let value: Value = serde_json::from_reader(response.into_reader().take(TAKE)).map_err(|_| "Plex returned an unreadable response.".to_string())?;
        let container = value.get("MediaContainer").filter(|v| v.is_object()).ok_or_else(|| "Plex returned an unexpected response.".to_string())?;
        let batch = match container.get("Metadata") {
            Some(Value::Array(items)) => items.clone(),
            None | Some(Value::Null) => Vec::new(),
            Some(_) => return Err("Plex returned an unexpected response.".into()),
        };
        if batch.is_empty() && start == 0 && !container.as_object().is_some_and(|o| o.contains_key("Metadata") || o.contains_key("size") || o.contains_key("totalSize")) {
            return Err("Plex returned an unexpected response.".into());
        }
        let count = batch.len();
        out.extend(batch);
        if count < 200 || out.len() >= max_items {
            out.truncate(max_items);
            break;
        }
        if let Some(total) = container.get("totalSize").and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))) {
            if out.len() as u64 >= total {
                break;
            }
        }
        start = start.saturating_add(count);
        if start >= 1_000_000 {
            break;
        }
    }
    Ok(out)
}

fn fetch_sections(conn: &Connection, client_id: &str) -> Result<Vec<Value>, String> {
    let value = get_json_at(&conn.base, &conn.token, client_id, "/library/sections/all")?;
    let sections = value.get("MediaContainer").and_then(|c| c.get("Directory")).and_then(Value::as_array).ok_or_else(|| "Plex returned an unreadable library list.".to_string())?;
    Ok(sections.to_vec())
}

fn fetch_history(conn: &Connection, client_id: &str) -> Result<HashMap<String, i64>, String> {
    let history = fetch_pages(conn, client_id, "/status/sessions/history/all?sort=viewedAt:desc", 2000)?;
    let mut latest = HashMap::new();
    for item in history {
        let Some(key) = item.get("ratingKey").and_then(id_text) else { continue };
        let Some(at) = item.get("viewedAt").and_then(Value::as_i64).filter(|n| *n > 0).and_then(|s| s.checked_mul(1000)) else { continue };
        latest.entry(key).and_modify(|t: &mut i64| if at > *t { *t = at }).or_insert(at);
    }
    Ok(latest)
}

fn id_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => n.as_i64().filter(|n| *n >= 0).map(|n| n.to_string()),
        _ => None,
    }
}

fn clean_token(input: &str) -> Result<&str, String> {
    let token = input.trim();
    if token.is_empty() || token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Enter a valid Plex token.".into());
    }
    Ok(token)
}

fn token_user(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = String::from("plex-user-");
    for b in &digest[..6] {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn display_name(input: &str) -> String {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).take(120).collect();
    if name.is_empty() { "Plex".into() } else { name }
}

fn sign_in_link(link: &Link, client_id: &str, base: &str, token: &str) -> Result<(), String> {
    let base = address(base, "Plex")?;
    let token = clean_token(token)?;
    let sections = get_json_at(&base, token, client_id, "/library/sections/all")?;
    if sections.get("MediaContainer").and_then(|c| c.get("Directory")).and_then(Value::as_array).is_none() {
        return Err("That address didn't answer like a Plex server.".into());
    }
    let info = get_json_at(&base, token, client_id, "/").unwrap_or(Value::Null);
    let root = info.get("MediaContainer").unwrap_or(&Value::Null);
    let name = display_name(root.get("friendlyName").and_then(Value::as_str).unwrap_or("Plex"));
    // The server owner's name is not the signed-in user's: only a token the server accepts as its own admin gets a name.
    let user = get_json_at(&base, token, client_id, "/myplex/account")
        .ok()
        .and_then(|v| v.get("MyPlex")?.get("username")?.as_str().map(|u| u.trim().to_string()))
        .filter(|u| valid_user(u))
        .unwrap_or_else(|| token_user(token));
    let key = connections(link, Kind::Plex)
        .into_iter()
        .find(|c| c.base == base && c.user == user)
        .map(|c| c.key)
        .unwrap_or_else(|| format!("{}:{}", Kind::Plex.setting(), jasktv_engine::random_hex(16)));
    link.put_record("st", &key, json!({"base": base, "token": token, "user": user, "name": name}))
}

pub(super) fn sign_in(core: &Core, base: &str, token: &str) -> Result<(), String> {
    sign_in_link(&core.link, &client_id(core), base, token)
}

fn safe_path(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty() && s.len() <= 2048 && s.starts_with('/') && !s.starts_with("//") && !s.contains(['\\', '\r', '\n', '\0'])).then_some(s)
}

fn parse_tmdb_text(text: &str) -> Option<i64> {
    let lower = text.to_ascii_lowercase();
    for scheme in ["tmdb://", "themoviedb://"] {
        if let Some(at) = lower.find(scheme) {
            let rest = &text[at + scheme.len()..];
            let digits: String = rest.chars().take_while(|c: &char| c.is_ascii_digit()).collect();
            if let Ok(id) = digits.parse::<i64>() {
                if id > 0 {
                    return Some(id);
                }
            }
        }
    }
    None
}

fn tmdb_id(v: &Value) -> Option<i64> {
    if let Some(id) = v.get("guid").and_then(Value::as_str).and_then(parse_tmdb_text) {
        return Some(id);
    }
    for g in v.get("Guid").and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = g.as_str().and_then(parse_tmdb_text)
            .or_else(|| g.get("id").and_then(Value::as_str).and_then(parse_tmdb_text))
            .or_else(|| g.get("tag").and_then(Value::as_str).and_then(parse_tmdb_text))
        {
            return Some(id);
        }
    }
    None
}

struct MediaPick {
    part: Option<String>,
    file: Option<String>,
    size: u64,
    width: Option<i64>,
    height: Option<i64>,
    duration: Option<i64>,
}

fn media_pick(meta: &Value) -> MediaPick {
    let mut best: Option<((bool, i64), MediaPick)> = None;
    for media in meta.get("Media").and_then(Value::as_array).into_iter().flatten() {
        let parts = media.get("Part").and_then(Value::as_array);
        let chosen = parts.into_iter().flatten().find(|p| p.get("key").and_then(Value::as_str).and_then(safe_path).is_some()).or_else(|| parts.and_then(|a| a.first()));
        let part = chosen.and_then(|p| p.get("key").and_then(Value::as_str).and_then(safe_path)).map(str::to_string);
        let file = chosen.and_then(|p| p.get("file").and_then(Value::as_str)).filter(|f| !f.trim().is_empty()).map(str::to_string);
        let pick = MediaPick {
            part,
            file,
            size: chosen.and_then(|p| p.get("size").and_then(Value::as_u64)).unwrap_or(0),
            width: media.get("width").and_then(Value::as_i64).filter(|n| *n > 0),
            height: media.get("height").and_then(Value::as_i64).filter(|n| *n > 0),
            duration: media.get("duration").and_then(Value::as_i64).filter(|n| *n > 0).or_else(|| meta.get("duration").and_then(Value::as_i64).filter(|n| *n > 0)),
        };
        let rank = (pick.part.is_some(), pick.width.unwrap_or(0).saturating_mul(pick.height.unwrap_or(0)));
        if best.as_ref().is_none_or(|(r, _)| rank > *r) {
            best = Some((rank, pick));
        }
    }
    best.map(|(_, pick)| pick).unwrap_or_default()
}

impl Default for MediaPick {
    fn default() -> Self {
        Self { part: None, file: None, size: 0, width: None, height: None, duration: None }
    }
}

fn meta_duration(meta: &Value) -> Option<i64> {
    meta.get("duration").and_then(Value::as_i64).filter(|n| *n > 0).or_else(|| media_pick(meta).duration)
}

fn map_item(conn: &Connection, meta: &Value, show: Option<&Value>, history: &HashMap<String, i64>) -> Option<Mapped> {
    let episode = meta.get("type").and_then(Value::as_str) == Some("episode");
    let movie = meta.get("type").and_then(Value::as_str) == Some("movie");
    if !episode && !movie {
        return None;
    }
    let key = meta.get("ratingKey").and_then(id_text).filter(|id| valid_item(id))?;
    let id = format!("{}{key}", prefix(Kind::Plex, conn));
    let source = if episode { show.unwrap_or(meta) } else { meta };
    let source_key = if episode {
        show.and_then(|s| s.get("ratingKey")).and_then(id_text).filter(|id| valid_item(id))
    } else {
        Some(key.clone())
    };
    let pick = media_pick(meta);
    let title = meta.get("title").and_then(Value::as_str).unwrap_or("Untitled").to_string();
    let source_title = if episode {
        show.and_then(|s| s.get("title")).and_then(Value::as_str).or_else(|| meta.get("grandparentTitle").and_then(Value::as_str)).unwrap_or(&title).to_string()
    } else {
        title.clone()
    };
    let filename = pick
        .file
        .as_deref()
        .and_then(|p| p.rsplit(['/', '\\']).next())
        .filter(|s| !s.is_empty())
        .or_else(|| pick.part.as_deref().and_then(|p| p.rsplit('/').next()).filter(|s| !s.is_empty()))
        .unwrap_or("video");
    let mut f = crate::media::MediaFile::default();
    f.id = id.clone();
    f.path = filename.to_string();
    f.kind = if episode { "episode".into() } else { "movie".into() };
    f.guess_title = source_title.clone();
    f.title = Some(source_title);
    f.tmdb = if episode {
        show.and_then(tmdb_id)
            .or_else(|| meta.get("grandparentGuid").and_then(Value::as_str).and_then(parse_tmdb_text))
            .or_else(|| tmdb_id(meta))
    } else {
        tmdb_id(meta)
    };
    let year = if episode { source.get("year").and_then(Value::as_i64).or_else(|| meta.get("year").and_then(Value::as_i64)) } else { meta.get("year").and_then(Value::as_i64) };
    f.year = year.and_then(|y| i32::try_from(y).ok());
    if episode {
        f.season = meta.get("parentIndex").and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok());
        f.episode = meta.get("index").and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok());
        f.ep_title = Some(title);
        f.ep_overview = meta.get("summary").and_then(Value::as_str).map(str::to_string);
    }
    f.added = meta.get("addedAt").and_then(Value::as_i64).filter(|n| *n > 0).and_then(|s| s.checked_mul(1000)).unwrap_or(0);
    let duration = meta.get("duration").and_then(Value::as_i64).filter(|n| *n > 0).or(pick.duration).unwrap_or(0);
    f.duration = (duration > 0).then_some(duration as f64 / 1000.0);
    f.overview = source.get("summary").and_then(Value::as_str).map(str::to_string);
    let route = |source_id: &str, kind: &str| format!("/img/servers/plex/{}{source_id}/{kind}", prefix(Kind::Plex, conn));
    if let Some(source_id) = source_key.as_deref() {
        if source.get("thumb").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
            f.poster = Some(route(source_id, "Primary"));
        }
        if source.get("art").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
            f.backdrop = Some(route(source_id, "Backdrop"));
        }
    }
    if episode && meta.get("thumb").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
        f.still = Some(route(&key, "Primary"));
    }
    f.size = pick.size;
    f.video_width = pick.width;
    f.video_height = pick.height;
    f.rating = source.get("rating").and_then(Value::as_f64).or_else(|| meta.get("rating").and_then(Value::as_f64)).or_else(|| source.get("audienceRating").and_then(Value::as_f64));
    f.genres = source
        .get("Genre")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|g| g.get("tag").and_then(Value::as_str).or_else(|| g.as_str()).map(str::to_string))
        .collect();
    let view_offset = meta.get("viewOffset").and_then(Value::as_i64).unwrap_or(0).max(0);
    let watched = meta.get("viewCount").and_then(Value::as_i64).unwrap_or(0) > 0;
    let mut play = if watched && view_offset == 0 { duration } else { view_offset };
    if duration > 0 {
        play = play.min(duration);
    }
    let at = meta
        .get("lastViewedAt")
        .and_then(Value::as_i64)
        .filter(|n| *n > 0)
        .and_then(|s| s.checked_mul(1000))
        .or_else(|| history.get(&key).copied());
    let position = at
        .filter(|_| play > 0 || watched)
        .map(|at| (format!("own:{id}"), json!({"p": play, "d": duration.max(0), "t": at})));
    Some(Mapped { file: f, info: ItemInfo { duration, part: pick.part }, position })
}

fn timeline_url(base: &str, item: &str, state: &str, time: i64, duration: i64) -> String {
    let key = crate::search::enc(&format!("/library/metadata/{item}"));
    format!("{base}/:/timeline?ratingKey={}&key={key}&state={state}&time={}&duration={}", crate::search::enc(item), time.max(0), duration.max(0))
}

fn scrobble_url(base: &str, item: &str) -> String {
    format!("{base}/:/scrobble?identifier=com.plexapp.plugins.library&key={}", crate::search::enc(item))
}

fn send_request(method: &str, url: &str, conn: &Connection, client_id: &str) -> bool {
    let mut req = agent().request(method, url);
    for (name, value) in headers_for(conn, client_id) {
        req = req.set(&name, &value);
    }
    req.call().is_ok()
}

fn fetch_metadata(conn: &Connection, client_id: &str, item: &str) -> Result<Value, String> {
    let path = format!("/library/metadata/{}?includeGuids=1", crate::search::enc(item));
    let value = get_json_at(&conn.base, &conn.token, client_id, &path)?;
    value
        .get("MediaContainer")
        .and_then(|c| c.get("Metadata"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .cloned()
        .ok_or_else(|| "Plex didn't return that item.".to_string())
}

fn report_current(report: &Report) -> bool {
    report.link.as_ref().is_none_or(|link| connection_current(link, Kind::Plex, &report.connection))
}

fn send_report(report: &Report) {
    if !report_current(report) {
        return;
    }
    let duration = if report.duration > 0 {
        report.duration
    } else {
        fetch_metadata(&report.connection, &report.client_id, &report.item).ok().and_then(|m| meta_duration(&m)).unwrap_or(0)
    };
    let state = if report.final_ { "stopped" } else { "playing" };
    let timeline = timeline_url(&report.connection.base, &report.item, state, report.ms, duration);
    // Pause is also a final save here, so only most of the way through counts as watched: Plex scrobbles as played.
    let watched = report.final_ && duration > 0 && i128::from(report.ms.max(0)) * 100 >= i128::from(duration) * 80;
    let tries = if report.final_ { 3 } else { 1 };
    for i in 0..tries {
        if !report_current(report) {
            return;
        }
        if send_request("POST", &timeline, &report.connection, &report.client_id) {
            break;
        }
        if i + 1 < tries {
            if !report_current(report) {
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
            if !report_current(report) {
                return;
            }
        }
    }
    if watched {
        let scrobble = scrobble_url(&report.connection.base, &report.item);
        for i in 0..3 {
            if !report_current(report) {
                return;
            }
            if send_request("PUT", &scrobble, &report.connection, &report.client_id) {
                break;
            }
            if i + 1 < 3 {
                if !report_current(report) {
                    return;
                }
                std::thread::sleep(Duration::from_secs(2));
                if !report_current(report) {
                    return;
                }
            }
        }
    }
}

impl Plex {
    fn forget(&self, conn: &Connection) {
        self.info.lock().unwrap().retain(|(key, _), _| key != &conn.key);
        self.reports.0.lock().unwrap().entries.retain(|r| r.connection.key != conn.key);
    }

    fn refresh_link(&self, link: &Link, client_id: &str, conn: &Connection) -> Result<Catalog, String> {
        let sections = fetch_sections(conn, client_id)?;
        let mut movies = Vec::new();
        let mut shows: Vec<(String, Value)> = Vec::new();
        let mut seen_shows = HashSet::new();
        let mut seen_sections = HashSet::new();
        for section in &sections {
            let kind = section.get("type").and_then(Value::as_str).unwrap_or("");
            if (kind != "movie" && kind != "show") || section.get("hidden").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(key) = section.get("key").and_then(id_text).filter(|k| valid_item(k)) else { continue };
            if !seen_sections.insert((kind.to_string(), key.clone())) {
                continue;
            }
            let path = format!("/library/sections/{}/all?includeGuids=1", crate::search::enc(&key));
            let items = fetch_pages(conn, client_id, &path, 100_000)?;
            if kind == "movie" {
                movies.extend(items.into_iter().filter(|v| v.get("type").and_then(Value::as_str) == Some("movie")));
            } else {
                for show in items.into_iter().filter(|v| v.get("type").and_then(Value::as_str) == Some("show")) {
                    let Some(id) = show.get("ratingKey").and_then(id_text).filter(|id| valid_item(id)) else { continue };
                    if seen_shows.insert(id.clone()) {
                        shows.push((id, show));
                    }
                }
            }
        }
        let mut episodes = Vec::new();
        for chunk in shows.chunks(40) {
            let ids: Vec<&str> = chunk.iter().map(|(id, _)| id.as_str()).collect();
            let path = format!("/library/metadata/{}/allLeaves?includeGuids=1", ids.join(","));
            let leaves = fetch_pages(conn, client_id, &path, 100_000)?;
            episodes.extend(leaves.into_iter().filter(|v| v.get("type").and_then(Value::as_str) == Some("episode")));
        }
        let show_by_id: HashMap<String, Value> = shows.into_iter().collect();
        let history = fetch_history(conn, client_id).unwrap_or_default();
        let mut files = Vec::new();
        let mut positions = serde_json::Map::new();
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        for meta in movies {
            if let Some(mapped) = map_item(conn, &meta, None, &history) {
                if !seen.insert(mapped.file.id.clone()) {
                    continue;
                }
                let id = mapped.file.id.clone();
                files.push(mapped.file);
                entries.push((id, mapped.info));
                if let Some((key, value)) = mapped.position {
                    positions.insert(key, value);
                }
            }
        }
        for meta in episodes {
            let show_id = meta
                .get("grandparentRatingKey")
                .and_then(id_text)
                .or_else(|| meta.get("grandparentKey").and_then(Value::as_str).and_then(|k| k.rsplit('/').next()).filter(|s| valid_item(s)).map(str::to_string));
            let show = show_id.and_then(|id| show_by_id.get(&id));
            if let Some(mapped) = map_item(conn, &meta, show, &history) {
                if !seen.insert(mapped.file.id.clone()) {
                    continue;
                }
                let id = mapped.file.id.clone();
                files.push(mapped.file);
                entries.push((id, mapped.info));
                if let Some((key, value)) = mapped.position {
                    positions.insert(key, value);
                }
            }
        }
        let local: HashMap<String, Value> = link.synced(|s| {
            s.positions
                .iter()
                .filter_map(|(k, v)| k.strip_prefix("main|").filter(|k| k.starts_with("own:")).map(|k| (k.to_string(), v.clone())))
                .collect()
        });
        for (key, value) in positions.iter_mut() {
            if let Some(local_value) = local.get(key) {
                if local_value["t"].as_i64().unwrap_or(0) >= value["t"].as_i64().unwrap_or(0) {
                    *value = local_value.clone();
                }
            }
        }
        let mut info = self.info.lock().unwrap();
        info.retain(|(key, _), _| key != &conn.key);
        for (id, item) in entries {
            info.insert((conn.key.clone(), id), item);
        }
        Ok(Catalog {
            connection: Some(conn.clone()),
            files,
            positions,
            error: None,
            refreshed: Some(crate::link::now_ms()),
        })
    }

    fn stream_url_at(&self, conn: &Connection, client_id: &str, item: &str) -> (String, bool) {
        // `item` arrives stripped of the connection prefix; `info` is keyed by the full media file id.
        let key = (conn.key.clone(), format!("{}{item}", prefix(Kind::Plex, conn)));
        let cached = self.info.lock().unwrap().get(&key).cloned();
        let part = match cached {
            Some(info) => info.part,
            None => match fetch_metadata(conn, client_id, item) {
                Ok(meta) => {
                    let pick = media_pick(&meta);
                    let info = ItemInfo { duration: meta_duration(&meta).unwrap_or(0), part: pick.part.clone() };
                    self.info.lock().unwrap().insert(key, info);
                    pick.part
                }
                Err(_) => None,
            },
        };
        match part.and_then(|p| safe_path(&p).map(str::to_string)) {
            Some(path) => (format!("{}{path}", conn.base), false),
            None => (String::new(), false),
        }
    }

    fn report_at(&self, conn: &Connection, client_id: &str, item: &str, ms: i64, final_: bool) {
        self.report_at_link(None, conn, client_id, item, ms, final_);
    }

    fn report_at_link(&self, link: Option<Arc<Link>>, conn: &Connection, client_id: &str, item: &str, ms: i64, final_: bool) {
        let duration = self
            .info
            .lock()
            .unwrap()
            .get(&(conn.key.clone(), format!("{}{item}", prefix(Kind::Plex, conn))))
            .map_or(0, |info| info.duration);
        let report = Report { connection: conn.clone(), link, client_id: client_id.to_string(), item: item.to_string(), ms: ms.max(0), final_, duration };
        {
            let mut state = self.reports.0.lock().unwrap();
            if !report.final_ {
                if let Some(last) = state.entries.back_mut().filter(|last| !last.final_ && last.connection == report.connection && last.item == report.item) {
                    *last = report;
                    return;
                }
            }
            state.entries.push_back(report);
            if state.running {
                return;
            }
            state.running = true;
        }
        let reports = self.reports.clone();
        let spawned = std::thread::Builder::new().name("jasktv-plex-report".into()).spawn(move || loop {
            let report = {
                let mut state = reports.0.lock().unwrap();
                match state.entries.pop_front() {
                    Some(report) => report,
                    None => {
                        state.running = false;
                        break;
                    }
                }
            };
            if report_current(&report) {
                send_report(&report);
            }
        });
        if spawned.is_err() {
            let mut state = self.reports.0.lock().unwrap();
            state.running = false;
            state.entries.clear();
        }
    }

    fn action_link(&self, link: &Link, client_id: &str, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
        let result: Result<Value, String> = (|| -> Result<Value, String> {
            match action {
                "connect" | "token" => {
                    let base = v.get("address").and_then(Value::as_str).unwrap_or("");
                    let token = v.get("token").and_then(Value::as_str).unwrap_or("");
                    sign_in_link(link, client_id, base, token)?;
                    Ok(json!({"refresh": true}))
                }
                "disconnect" => {
                    let key = v.get("key").and_then(Value::as_str).ok_or_else(|| "Choose a Plex server to disconnect.".to_string())?;
                    let conn = connections(link, Kind::Plex)
                        .into_iter()
                        .find(|c| c.key == key)
                        .ok_or_else(|| "Unknown Plex server.".to_string())?;
                    link.remove_and_share("st", key, |_| {})?;
                    self.forget(&conn);
                    Ok(json!({"refresh": false}))
                }
                "refresh" => Ok(json!({"refresh": true})),
                _ => Err("Unknown Plex action.".into()),
            }
        })();
        match result {
            Ok(value) => (200, value),
            Err(error) => (200, json!({"error": error})),
        }
    }
}

impl ServerAdapter for Plex {
    fn kind(&self) -> Kind {
        Kind::Plex
    }

    fn refresh(&self, core: &Core, conn: &Connection) -> Result<Catalog, String> {
        self.refresh_link(&core.link, &client_id(core), conn)
    }

    fn headers(&self, core: &Core, conn: &Connection) -> Vec<(String, String)> {
        headers_for(conn, &client_id(core))
    }

    fn stream_url(&self, core: &Core, conn: &Connection, item: &str) -> (String, bool) {
        self.stream_url_at(conn, &client_id(core), item)
    }

    fn image_url(&self, conn: &Connection, id: &str) -> String {
        let (item, kind) = id
            .rsplit_once('/')
            .filter(|(_, k)| matches!(*k, "Primary" | "Backdrop"))
            .map(|(i, k)| (i, k))
            .unwrap_or((id, "Primary"));
        let element = if kind == "Backdrop" { "art" } else { "thumb" };
        format!("{}/library/metadata/{}/{element}/0", conn.base, crate::search::enc(item))
    }

    fn report(&self, core: &Core, conn: &Connection, id: &str, ms: i64, final_: bool) {
        self.report_at_link(Some(core.link.clone()), conn, &client_id(core), id, ms, final_);
    }

    fn action(&self, core: &Core, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        self.action_link(&core.link, &client_id(core), action, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    struct Fake {
        base: String,
        seen: Arc<Mutex<Vec<(String, String, Vec<(String, String)>)>>>,
        stop: Arc<AtomicBool>,
        server: Arc<tiny_http::Server>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Fake {
        fn start(handler: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> Self {
            let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
            let base = format!("http://{}", server.server_addr().to_ip().unwrap());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let (srv, log, running) = (server.clone(), seen.clone(), stop.clone());
            let thread = std::thread::spawn(move || {
                while !running.load(Ordering::SeqCst) {
                    let Ok(Some(req)) = srv.recv_timeout(Duration::from_millis(20)) else { continue };
                    let method = req.method().as_str().to_string();
                    let url = req.url().to_string();
                    let headers: Vec<(String, String)> = req.headers().iter().map(|h| (h.field.as_str().as_str().to_string(), h.value.as_str().to_string())).collect();
                    log.lock().unwrap().push((method.clone(), url.clone(), headers));
                    let (code, body) = handler(&method, &url);
                    let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(code));
                }
            });
            Self { base, seen, stop, server, thread: Some(thread) }
        }

        fn requests(&self) -> Vec<(String, String, Vec<(String, String)>)> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.unblock();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn link(name: &str) -> (Arc<Link>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("jasktv-plex-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (Link::load(dir.join("state.json"), "", 7000, "full", vec![]), dir)
    }

    fn conn(base: &str, token: &str) -> Connection {
        Connection { key: Kind::Plex.setting().into(), base: base.into(), token: token.into(), user: "tester".into(), name: "Home Plex".into() }
    }

    fn section(key: &str, kind: &str) -> Value {
        json!({"key": key, "type": kind, "title": kind})
    }

    fn movie() -> Value {
        json!({
            "type": "movie", "ratingKey": "101", "title": "Dune", "year": 2021, "summary": "Desert.",
            "duration": 60000, "addedAt": 1000, "thumb": "/library/metadata/101/thumb/1", "art": "/library/metadata/101/art/1",
            "guid": "plex://movie/abc", "Guid": [{"id": "tmdb://438631"}], "rating": 8.1, "Genre": [{"tag": "Science Fiction"}],
            "Media": [{"id": 1, "width": 1920, "height": 1080, "duration": 60000, "Part": [{"key": "/library/parts/11/file.mkv", "file": "/movies/Dune.mkv", "size": 12345}]}],
            "viewCount": 0
        })
    }

    fn show() -> Value {
        json!({
            "type": "show", "ratingKey": "300", "title": "Andor", "year": 2022, "summary": "Rebellion.",
            "thumb": "/library/metadata/300/thumb/1", "art": "/library/metadata/300/art/1",
            "guid": "plex://show/x", "Guid": [{"id": "tmdb://83867"}], "rating": 8.5, "Genre": [{"tag": "Drama"}]
        })
    }

    fn episode() -> Value {
        json!({
            "type": "episode", "ratingKey": "201", "title": "Episode One", "grandparentTitle": "Andor", "grandparentRatingKey": "300",
            "parentIndex": 1, "index": 2, "summary": "It starts.", "duration": 30000, "addedAt": 2000, "thumb": "/library/metadata/201/thumb/1",
            "Media": [{"id": 2, "width": 1280, "height": 720, "duration": 30000, "Part": [{"key": "/library/parts/22/file.mp4", "file": "/shows/Andor.S01E02.mp4", "size": 999}]}],
            "viewCount": 0
        })
    }

    #[test]
    fn music_photo_live_and_free_sections_are_ignored() {
        let fake = Fake::start(|_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => {
                let sections = [section("1", "movie"), section("2", "show"), section("3", "artist"), section("4", "photo"), section("5", "livetv"), section("6", "free")];
                (200, json!({"MediaContainer": {"Directory": sections}}).to_string())
            }
            "/library/sections/1/all" => (200, json!({"MediaContainer": {"Metadata": [movie()]}}).to_string()),
            "/library/sections/2/all" => (200, json!({"MediaContainer": {"Metadata": [show()]}}).to_string()),
            "/library/metadata/300/allLeaves" => (200, json!({"MediaContainer": {"Metadata": [episode()]}}).to_string()),
            "/status/sessions/history/all" => (200, json!({"MediaContainer": {"Metadata": []}}).to_string()),
            _ => (404, String::new()),
        });
        let (link, dir) = link("sections");
        let c = conn(&fake.base, "tok");
        let cat = Plex::default().refresh_link(&link, "client", &c).expect("refresh");
        let ids: Vec<String> = cat.files.iter().map(|f| f.id.clone()).collect();
        assert_eq!(ids, vec!["plex-101", "plex-201"], "only movie and show sections produce files");
        let seen = fake.requests();
        assert!(seen.iter().any(|(_, url, _)| url == "/library/sections/all"));
        for bad in ["/library/sections/3/all", "/library/sections/4/all", "/library/sections/5/all", "/library/sections/6/all"] {
            assert!(!seen.iter().any(|(_, url, _)| url.starts_with(bad)), "{bad} must not be read");
        }
        assert!(
            !seen.iter().any(|(_, url, _)| url.contains("/livetv") || url.contains("/media/providers") || url.starts_with("/:/")),
            "live TV, free providers and playback endpoints are never asked during a catalogue refresh"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn movies_shows_and_leaves_become_media_files() {
        let fake = Fake::start(|_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => (200, json!({"MediaContainer": {"Directory": [section("1", "movie"), section("2", "show")]}}).to_string()),
            "/library/sections/1/all" => (200, json!({"MediaContainer": {"Metadata": [movie()]}}).to_string()),
            "/library/sections/2/all" => (200, json!({"MediaContainer": {"Metadata": [show()]}}).to_string()),
            "/library/metadata/300/allLeaves" => (200, json!({"MediaContainer": {"Metadata": [episode()]}}).to_string()),
            "/status/sessions/history/all" => (200, json!({"MediaContainer": {"Metadata": []}}).to_string()),
            _ => (404, String::new()),
        });
        let (link, dir) = link("files");
        let c = conn(&fake.base, "tok");
        let p = Plex::default();
        let cat = p.refresh_link(&link, "client", &c).expect("refresh");
        assert_eq!(cat.files.len(), 2);
        let film = &cat.files[0];
        assert_eq!((film.id.as_str(), film.kind.as_str(), film.title.as_deref()), ("plex-101", "movie", Some("Dune")));
        assert_eq!((film.path.as_str(), film.tmdb, film.year, film.added, film.size), ("Dune.mkv", Some(438631), Some(2021), 1_000_000, 12345));
        assert_eq!((film.video_width, film.video_height, film.duration), (Some(1920), Some(1080), Some(60.0)));
        assert_eq!(film.poster.as_deref(), Some("/img/servers/plex/plex-101/Primary"));
        assert_eq!(film.backdrop.as_deref(), Some("/img/servers/plex/plex-101/Backdrop"));
        assert_eq!(film.genres, vec!["Science Fiction"]);
        let ep = &cat.files[1];
        assert_eq!((ep.id.as_str(), ep.kind.as_str(), ep.season, ep.episode), ("plex-201", "episode", Some(1), Some(2)));
        assert_eq!((ep.title.as_deref(), ep.ep_title.as_deref(), ep.tmdb), (Some("Andor"), Some("Episode One"), Some(83867)));
        assert_eq!(ep.still.as_deref(), Some("/img/servers/plex/plex-201/Primary"));
        assert_eq!(ep.poster.as_deref(), Some("/img/servers/plex/plex-300/Primary"));
        let requests = fake.requests();
        let all = requests.iter().find(|(_, url, _)| url.starts_with("/library/sections/1/all")).unwrap();
        assert!(all.2.iter().any(|(k, v)| k.eq_ignore_ascii_case("X-Plex-Token") && v == "tok"));
        assert!(all.2.iter().any(|(k, v)| k.eq_ignore_ascii_case("X-Plex-Client-Identifier") && v == "client"));
        assert!(all.2.iter().any(|(k, v)| k.eq_ignore_ascii_case("Accept") && v == "application/json"));
        assert_eq!(p.image_url(&c, "101/Primary"), format!("{}/library/metadata/101/thumb/0", fake.base));
        assert_eq!(p.image_url(&c, "101/Backdrop"), format!("{}/library/metadata/101/art/0", fake.base));
        let (url, transcode) = p.stream_url_at(&c, "client", "101");
        assert_eq!(url, format!("{}/library/parts/11/file.mkv", fake.base));
        assert!(!transcode && !url.contains("tok"), "token stays in headers");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn section_leaves_and_metadata_requests_ask_for_guids() {
        let fake = Fake::start(|_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => (200, json!({"MediaContainer": {"Directory": [section("1", "movie"), section("2", "show")]}}).to_string()),
            "/library/sections/1/all" => (200, json!({"MediaContainer": {"Metadata": [movie()]}}).to_string()),
            "/library/sections/2/all" => (200, json!({"MediaContainer": {"Metadata": [show()]}}).to_string()),
            "/library/metadata/300/allLeaves" => (200, json!({"MediaContainer": {"Metadata": [episode()]}}).to_string()),
            "/library/metadata/101" => (200, json!({"MediaContainer": {"Metadata": [movie()]}}).to_string()),
            "/status/sessions/history/all" => (200, json!({"MediaContainer": {"Metadata": []}}).to_string()),
            _ => (404, String::new()),
        });
        let (link, dir) = link("guids");
        let c = conn(&fake.base, "tok");
        Plex::default().refresh_link(&link, "client", &c).expect("refresh");
        // A fresh adapter has no cached part for 101, so stream_url_at fetches its metadata.
        let (url, _) = Plex::default().stream_url_at(&c, "client", "101");
        assert_eq!(url, format!("{}/library/parts/11/file.mkv", fake.base));
        let seen = fake.requests();
        for path in ["/library/sections/1/all", "/library/sections/2/all", "/library/metadata/300/allLeaves", "/library/metadata/101"] {
            let asked = seen
                .iter()
                .any(|(_, url, _)| url.split('?').next() == Some(path) && query(url).get("includeGuids").map(String::as_str) == Some("1"));
            assert!(asked, "{path} must ask for includeGuids=1");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn wait_report(fake: &Fake, offset: usize) -> (String, String, Vec<(String, String)>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(found) = fake.requests().into_iter().skip(offset).find(|(method, url, _)| {
                (method == "POST" && url.starts_with("/:/timeline")) || (method == "PUT" && url.starts_with("/:/scrobble"))
            }) {
                return found;
            }
            assert!(Instant::now() < deadline, "playback report did not arrive");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_idle(p: &Plex) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while p.reports.0.lock().unwrap().running {
            assert!(Instant::now() < deadline, "the report worker did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn query(url: &str) -> HashMap<String, String> {
        url.split_once('?')
            .map(|(_, q)| {
                q.split('&')
                    .filter_map(|pair| pair.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn timeline_post_carries_state_time_duration_and_rating_key() {
        let fake = Fake::start(|_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => (200, json!({"MediaContainer": {"Directory": [section("1", "movie")]}}).to_string()),
            "/library/sections/1/all" => (200, json!({"MediaContainer": {"Metadata": [movie()]}}).to_string()),
            "/status/sessions/history/all" => (200, json!({"MediaContainer": {"Metadata": []}}).to_string()),
            "/:/timeline" | "/:/scrobble" => (200, json!({"MediaContainer": {"size": 0}}).to_string()),
            _ => (404, String::new()),
        });
        let (link, dir) = link("timeline");
        let c = conn(&fake.base, "tok");
        let p = Plex::default();
        p.refresh_link(&link, "client", &c).expect("refresh");
        let before = fake.requests().len();
        p.report_at(&c, "client", "101", 12000, false);
        let first = wait_report(&fake, before);
        assert_eq!(first.0, "POST");
        assert!(first.1.starts_with("/:/timeline?"));
        let q = query(&first.1);
        assert_eq!(q.get("state").map(String::as_str), Some("playing"));
        assert_eq!(q.get("time").map(String::as_str), Some("12000"));
        assert_eq!(q.get("duration").map(String::as_str), Some("60000"));
        assert_eq!(q.get("ratingKey").map(String::as_str), Some("101"));
        assert_eq!(q.get("key").map(String::as_str), Some("%2Flibrary%2Fmetadata%2F101"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrobble_happens_only_on_the_final_report() {
        let fake = Fake::start(|_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => (200, json!({"MediaContainer": {"Directory": [section("1", "movie")]}}).to_string()),
            "/library/sections/1/all" => (200, json!({"MediaContainer": {"Metadata": [movie()]}}).to_string()),
            "/status/sessions/history/all" => (200, json!({"MediaContainer": {"Metadata": []}}).to_string()),
            "/:/timeline" | "/:/scrobble" => (200, json!({"MediaContainer": {"size": 0}}).to_string()),
            _ => (404, String::new()),
        });
        let (link, dir) = link("scrobble");
        let c = conn(&fake.base, "tok");
        let p = Plex::default();
        p.refresh_link(&link, "client", &c).expect("refresh");
        let before = fake.requests().len();
        p.report_at(&c, "client", "101", 12000, false);
        let _first = wait_report(&fake, before);
        p.report_at(&c, "client", "101", 59000, true);
        let second = wait_report(&fake, before + 1);
        assert_eq!((second.0.as_str(), second.1.starts_with("/:/timeline?")), ("POST", true), "the final timeline comes before the scrobble");
        assert_eq!(query(&second.1).get("state").map(String::as_str), Some("stopped"));
        let third = wait_report(&fake, before + 2);
        assert_eq!(third.0, "PUT");
        assert!(third.1.starts_with("/:/scrobble?"));
        let q = query(&third.1);
        assert_eq!(q.get("key").map(String::as_str), Some("101"));
        assert_eq!(q.get("identifier").map(String::as_str), Some("com.plexapp.plugins.library"));
        wait_idle(&p);
        let after = fake.requests();
        let scrobbles: Vec<_> = after.iter().filter(|(m, u, _)| m == "PUT" && u.starts_with("/:/scrobble")).collect();
        assert_eq!(scrobbles.len(), 1, "one scrobble only, and only at the final report");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_final_report_early_in_playback_does_not_scrobble() {
        let fake = Fake::start(|_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => (200, json!({"MediaContainer": {"Directory": [section("1", "movie")]}}).to_string()),
            "/library/sections/1/all" => (200, json!({"MediaContainer": {"Metadata": [movie()]}}).to_string()),
            "/status/sessions/history/all" => (200, json!({"MediaContainer": {"Metadata": []}}).to_string()),
            "/:/timeline" | "/:/scrobble" => (200, json!({"MediaContainer": {"size": 0}}).to_string()),
            _ => (404, String::new()),
        });
        let (link, dir) = link("early-final");
        let c = conn(&fake.base, "tok");
        let p = Plex::default();
        p.refresh_link(&link, "client", &c).expect("refresh");
        let before = fake.requests().len();
        p.report_at(&c, "client", "101", 6000, true);
        let stopped = wait_report(&fake, before);
        assert_eq!(query(&stopped.1).get("state").map(String::as_str), Some("stopped"));
        wait_idle(&p);
        assert!(
            !fake.requests().iter().any(|(method, url, _)| method == "PUT" && url.starts_with("/:/scrobble")),
            "a pause a tenth of the way in must not mark the film played on Plex"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn view_offset_merge_keeps_newer_local_t() {
        let state = Arc::new(Mutex::new((1000, 1000)));
        let response = state.clone();
        let fake = Fake::start(move |_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => (200, json!({"MediaContainer": {"Directory": [section("1", "movie")]}}).to_string()),
            "/library/sections/1/all" => {
                let (offset, at) = *response.lock().unwrap();
                let mut film = movie();
                film["viewOffset"] = json!(offset);
                film["lastViewedAt"] = json!(at);
                (200, json!({"MediaContainer": {"Metadata": [film]}}).to_string())
            }
            "/status/sessions/history/all" => (200, json!({"MediaContainer": {"Metadata": []}}).to_string()),
            _ => (404, String::new()),
        });
        let (link, dir) = link("offset");
        let c = conn(&fake.base, "tok");
        link.remember_position("main|own:plex-101", json!({"p": 9000, "d": 60000, "t": 2_000_000}));
        let p = Plex::default();
        let first = p.refresh_link(&link, "client", &c).expect("first refresh");
        assert_eq!(first.positions["own:plex-101"], json!({"p": 9000, "d": 60000, "t": 2_000_000}), "older server offset keeps the local place");
        *state.lock().unwrap() = (3000, 3000);
        let second = p.refresh_link(&link, "client", &c).expect("second refresh");
        assert_eq!(second.positions["own:plex-101"], json!({"p": 3000, "d": 60000, "t": 3_000_000}), "a newer server offset replaces it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unauthorized_or_offline_refresh_keeps_old_cache() {
        let unauthorized = Fake::start(|_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => (401, String::new()),
            _ => (404, String::new()),
        });
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let offline = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let (link, dir) = link("cache");
        let p = Plex::default();
        let servers = crate::api::media_servers::Servers::with_adapter(dir.join("cache"), adapter());
        std::fs::create_dir_all(dir.join("cache")).unwrap();
        for (name, base, token) in [("unauthorized", unauthorized.base.as_str(), "secret-401"), ("offline", offline.as_str(), "secret-offline")] {
            let c = conn(base, token);
            let old = || Catalog {
                connection: Some(c.clone()),
                files: vec![crate::media::MediaFile { id: "plex-old".into(), path: "Old.mkv".into(), ..Default::default() }],
                positions: json!({"own:plex-old": {"p": 100, "d": 60000, "t": 5}}).as_object().unwrap().clone(),
                error: None,
                refreshed: Some(7),
            };
            let cache = servers.cache_path(Kind::Plex, &c);
            std::fs::write(&cache, crate::api::media_servers::Servers::encode_cache(&old()).unwrap()).unwrap();
            {
                let mut catalog = servers.catalog.write().unwrap();
                servers.install_catalog_locked(&mut catalog, &c, old());
            }
            let error = match p.refresh_link(&link, "client", &c) {
                Ok(_) => panic!("{name}: refresh should fail"),
                Err(error) => error,
            };
            assert!(!error.contains(token), "error must not carry the token");
            assert!(!error.contains(&c.base), "error must not carry the address");
            {
                let mut catalog = servers.catalog.write().unwrap();
                servers.record_error_locked(&mut catalog, &c, error);
                let kept = &catalog[&c.key];
                assert_eq!(kept.files[0].id, "plex-old", "{name}: old files stay when refresh fails");
                assert_eq!(kept.positions["own:plex-old"]["p"], 100, "{name}: old positions stay");
                assert!(kept.error.is_some());
            }
            let saved: crate::api::media_servers::CachedCatalog = serde_json::from_slice(&std::fs::read(&cache).unwrap()).unwrap();
            assert_eq!(saved.files[0].id, "plex-old", "{name}: the disk cache is untouched");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_connect_joins_the_existing_connection() {
        let fake = Fake::start(|_, url| match url.split('?').next().unwrap() {
            "/library/sections/all" => (200, json!({"MediaContainer": {"Directory": []}}).to_string()),
            "/" => (200, json!({"MediaContainer": {"friendlyName": "Home Plex"}}).to_string()),
            "/myplex/account" => (200, json!({"MyPlex": {"username": "tester"}}).to_string()),
            _ => (404, String::new()),
        });
        let (link, dir) = link("connect");
        let p = Plex::default();
        let body = json!({"address": fake.base.as_str(), "token": "tok-one"}).to_string();
        assert_eq!(p.action_link(&link, "client", "connect", Some(body.as_bytes())), (200, json!({"refresh": true})));
        let first = connections(&link, Kind::Plex);
        assert_eq!(first.len(), 1);
        assert_eq!((first[0].base.as_str(), first[0].name.as_str(), first[0].user.as_str()), (fake.base.as_str(), "Home Plex", "tester"));
        let retry = json!({"address": fake.base.as_str(), "token": "tok-two"}).to_string();
        assert_eq!(p.action_link(&link, "client", "token", Some(retry.as_bytes())), (200, json!({"refresh": true})));
        let joined = connections(&link, Kind::Plex);
        assert_eq!(joined.len(), 1, "reconnect joins base and user instead of adding a duplicate");
        assert_eq!(joined[0].key, first[0].key);
        assert_eq!(joined[0].token, "tok-two", "reconnect refreshes the token");
        let bad = Fake::start(|_, _| (401, String::new()));
        let bad_body = json!({"address": bad.base.as_str(), "token": "bad"}).to_string();
        let failed = p.action_link(&link, "client", "connect", Some(bad_body.as_bytes()));
        assert!(failed.1.get("error").is_some());
        assert!(!failed.1["error"].as_str().unwrap().contains("bad"));
        assert_eq!(connections(&link, Kind::Plex).len(), 1, "a rejected token adds nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_disconnected_plex_connection_stops_retrying_queued_reports() {
        let (link, dir) = link("disconnect-report");
        let hook = link.clone();
        let fake = Fake::start(move |_, url| {
            if url.starts_with("/:/timeline") {
                let _ = hook.remove_and_share("st", Kind::Plex.setting(), |_| {});
                (500, String::new())
            } else {
                (200, String::new())
            }
        });
        let c = conn(&fake.base, "tok");
        link.put_record("st", Kind::Plex.setting(), json!({ "base": c.base.clone(), "token": c.token.clone(), "user": c.user.clone(), "name": c.name.clone() })).unwrap();
        let p = Plex::default();
        p.info.lock().unwrap().insert((c.key.clone(), format!("{}{}", prefix(Kind::Plex, &c), "101")), ItemInfo { duration: 60000, part: None });
        p.report_at_link(Some(link.clone()), &c, "client", "101", 59000, true);
        wait_idle(&p);
        let requests = fake.requests();
        let timelines = requests.iter().filter(|(m, u, _)| m == "POST" && u.starts_with("/:/timeline")).count();
        assert_eq!(timelines, 1, "the report was retried after the server was disconnected");
        assert!(!requests.iter().any(|(m, u, _)| m == "PUT" && u.starts_with("/:/scrobble")), "a disconnected server must not be scrobbled");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
