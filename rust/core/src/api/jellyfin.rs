//! Jellyfin server discovery on the local network.

use serde_json::{json, Value};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

/// Jellyfin's discovery protocol broadcasts a question to UDP 7359. Discovery is only a hint:
/// the user must still authenticate with the server they select.
pub(super) fn discover() -> (u16, Value) {
    let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
        Ok(socket) => socket,
        Err(_) => return (500, json!({"error": "Couldn't start Jellyfin discovery."})),
    };
    if socket.set_broadcast(true).is_err()
        || socket
            .send_to(
                b"who is JellyfinServer?",
                SocketAddrV4::new(Ipv4Addr::BROADCAST, 7359),
            )
            .is_err()
    {
        return (
            500,
            json!({"error": "Couldn't search for Jellyfin servers."}),
        );
    }
    let deadline = Instant::now() + Duration::from_millis(1200);
    let mut servers: Vec<Value> = Vec::new();
    let mut buf = [0u8; 8192];
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if socket.set_read_timeout(Some(left)).is_err() {
            break;
        }
        let Ok((len, _)) = socket.recv_from(&mut buf) else {
            break;
        };
        let Ok(reply) = serde_json::from_slice::<Value>(&buf[..len]) else {
            continue;
        };
        let (Some(id), Some(name), Some(address)) = (
            reply["Id"].as_str(),
            reply["Name"].as_str(),
            reply["Address"].as_str(),
        ) else {
            continue;
        };
        if id.is_empty() || !(address.starts_with("http://") || address.starts_with("https://")) {
            continue;
        }
        if servers.iter().any(|v| v["id"] == id) {
            continue;
        }
        servers.push(json!({"id": id, "name": name, "address": address}));
    }
    (200, json!({"servers": servers}))
}

use super::{owned_files_changed, same_media_files};
use crate::{media::MediaFile, Core};
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};

const SETTING: &str = "jellyfinConnection";
fn auth(core: &Core) -> String {
    format!("MediaBrowser Client=\"jaskTV\", Device=\"jaskTV\", DeviceId=\"jasktv-{}\", Version=\"1.0\"", core.link.installation_tag())
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Connection {
    key: String,
    base: String,
    token: String,
    user: String,
    name: String,
}
#[derive(Clone)]
struct Playback {
    connection: Connection,
    source: String,
    session: Option<String>,
    transcode: bool,
    at: Instant,
}
struct Pending {
    base: String,
    secret: String,
    code: String,
}
#[derive(Default)]
pub(super) struct Jellyfin {
    cache_dir: std::path::PathBuf,
    pending: Mutex<Option<Pending>>,
    catalog: RwLock<HashMap<String, Catalog>>,
    refresh_lock: Mutex<()>,
    actions: Mutex<()>,
    playback: Mutex<HashMap<String, Playback>>,
    reports: Mutex<Option<Arc<ReportQueue>>>,
    /// Bumped whenever a catalog entry is replaced or removed (see revision()).
    revision: AtomicU64,
}
#[derive(Default)]
struct Catalog {
    connection: Option<Connection>,
    files: Vec<MediaFile>,
    positions: serde_json::Map<String, Value>,
    error: Option<String>,
    refreshed: Option<i64>,
}
#[derive(Default)]
struct ReportQueue {
    entries: Mutex<VecDeque<Report>>,
    ready: Condvar,
}
struct Report {
    playback: Option<Playback>,
    auth: String,
    connection: Connection,
    id: String,
    ticks: i64,
    final_: bool,
}

fn agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(4))
                .timeout(Duration::from_secs(15))
                .build()
        })
        .clone()
}
fn address(input: &str) -> Result<String, String> {
    let input = input.trim().trim_end_matches('/');
    if !(input.starts_with("http://") || input.starts_with("https://"))
        || input.contains(['?', '#', '@', '\r', '\n', ' '])
    {
        return Err("Enter a full Jellyfin address beginning with http:// or https://.".into());
    }
    Ok(input.to_string())
}
fn connections(core: &Core) -> Vec<Connection> {
    core.link.synced(|s| {
        s.settings
            .iter()
            .filter_map(|(key, v)| {
                if key != SETTING && !key.starts_with("jellyfinConnection:") {
                    return None;
                }
                let c = Connection {
                    key: key.clone(),
                    base: address(v["base"].as_str()?).ok()?,
                    token: v["token"].as_str()?.to_string(),
                    user: v["user"].as_str()?.to_string(),
                    name: v["name"].as_str().unwrap_or("Jellyfin").to_string(),
                };
                (!c.token.is_empty() && valid_id(&c.user)).then_some(c)
            })
            .collect()
    })
}
fn prefix(c: &Connection) -> String {
    if c.key == SETTING {
        "jf-".into()
    } else {
        format!("jf-{}-", c.key.trim_start_matches("jellyfinConnection:"))
    }
}
fn item_connection(core: &Core, id: &str) -> Option<(Connection, String)> {
    connections(core).into_iter().find_map(|c| {
        let item = id.strip_prefix(&prefix(&c))?.to_string();
        valid_id(&item).then_some((c, item))
    })
}
fn valid_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn get(header: &str, base: &str, path: &str, token: Option<&str>) -> Result<Value, String> {
    let auth = token
        .map(|t| format!("{header}, Token=\"{t}\""))
        .unwrap_or_else(|| header.to_string());
    agent()
        .get(&format!("{base}{path}"))
        .set("Authorization", &auth)
        .call()
        .map_err(|_| "Couldn't reach Jellyfin or it rejected the request.".to_string())?
        .into_json()
        .map_err(|_| "Jellyfin returned an unreadable response.".into())
}
fn post(header: &str, base: &str, path: &str, data: Value) -> Result<Value, String> {
    agent()
        .post(&format!("{base}{path}"))
        .set("Authorization", header)
        .send_json(data)
        .map_err(|_| "Jellyfin couldn't complete that request.".to_string())?
        .into_json()
        .map_err(|_| "Jellyfin returned an unreadable response.".into())
}

#[derive(serde::Deserialize)]
struct CachedCatalog {
    files: Vec<MediaFile>,
    positions: serde_json::Map<String, Value>,
    refreshed: Option<i64>,
}
#[derive(serde::Serialize)]
struct CachedCatalogRef<'a> {
    files: &'a [MediaFile],
    positions: &'a serde_json::Map<String, Value>,
    refreshed: Option<i64>,
}
fn connection_revision(conns: &[Connection]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut rows = conns.iter().collect::<Vec<_>>();
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // Every field files() filters on: a settings/auth edit must invalidate even before a refresh.
    for c in rows {
        c.key.hash(&mut h);
        c.base.hash(&mut h);
        c.token.hash(&mut h);
        c.user.hash(&mut h);
        c.name.hash(&mut h);
    }
    h.finish()
}
/// Whether a successfully fetched catalogue needs a disk cache write: only when files or
/// positions changed (a refreshed-only pass keeps the old persisted timestamp, still non-null).
fn needs_cache_write(old: Option<&Catalog>, next: &Catalog) -> bool {
    old.is_none_or(|old| {
        !same_media_files(&old.files, &next.files) || old.positions != next.positions
    })
}
impl Jellyfin {
    pub(super) fn new(cache_dir: std::path::PathBuf) -> Self {
        Self {
            cache_dir,
            ..Default::default()
        }
    }
    fn cache_path(&self, c: &Connection) -> std::path::PathBuf {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(format!("{}\n{}\n{}", c.base, c.user, c.token));
        self.cache_dir.join(format!("jellyfin-{hash:x}.json"))
    }
    /// Publish a catalogue entry under the write lock, bumping the derived-snapshot revision only
    /// when the files visible to `c` actually change.
    fn install_catalog_locked(
        &self,
        catalog: &mut HashMap<String, Catalog>,
        c: &Connection,
        next: Catalog,
    ) -> bool {
        let old = catalog
            .get(&c.key)
            .filter(|d| d.connection.as_ref() == Some(c));
        let changed = owned_files_changed(old.map(|d| d.files.as_slice()), &next.files);
        catalog.insert(c.key.clone(), next);
        if changed {
            self.bump();
        }
        changed
    }
    /// Record a refresh error, keeping any matching catalogue's files/positions intact. Errors do
    /// not change the derived owned snapshot, so the file revision stays put.
    fn record_error_locked(
        &self,
        catalog: &mut HashMap<String, Catalog>,
        c: &Connection,
        error: String,
    ) {
        let data = catalog.entry(c.key.clone()).or_default();
        if data.connection.as_ref() != Some(c) {
            *data = Catalog::default();
        }
        data.connection = Some(c.clone());
        data.error = Some(error);
    }
    fn restore(&self, c: &Connection) {
        let mut catalog = self.catalog.write().unwrap();
        if catalog
            .get(&c.key)
            .is_some_and(|d| d.connection.as_ref() == Some(c))
        {
            return;
        }
        if let Ok(file) = std::fs::File::open(self.cache_path(c)) {
            if let Ok(saved) = serde_json::from_reader::<_, CachedCatalog>(file) {
                if saved.files.iter().all(|f| f.id.starts_with(&prefix(c))) {
                    self.install_catalog_locked(
                        &mut catalog,
                        c,
                        Catalog {
                            connection: Some(c.clone()),
                            files: saved.files,
                            positions: saved.positions,
                            refreshed: saved.refreshed,
                            error: None,
                        },
                    );
                }
            }
        }
    }
    fn encode_cache(data: &Catalog) -> Option<Vec<u8>> {
        serde_json::to_vec(&CachedCatalogRef {
            files: &data.files,
            positions: &data.positions,
            refreshed: data.refreshed,
        })
        .ok()
    }
    /// Disk I/O happens after the catalogue lock is released.
    fn write_cache(&self, c: &Connection, bytes: &[u8]) {
        let path = self.cache_path(c);
        let temp = path.with_extension("tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        if let Ok(file) = options.open(&temp) {
            use std::io::Write;
            let mut writer = std::io::BufWriter::new(file);
            if writer.write_all(bytes).is_ok() && writer.flush().is_ok() {
                drop(writer);
                let _ = std::fs::rename(temp, path);
            }
        }
    }
    pub(super) fn status(&self, core: &Core) -> Value {
        let pending = self.pending.lock().unwrap();
        let connections = connections(core);
        let catalog = self.catalog.read().unwrap();
        let servers: Vec<Value> = connections.iter().map(|c| {
            let data = catalog.get(&c.key).filter(|data| data.connection.as_ref() == Some(c));
            json!({"key":c.key,"address":c.base,"name":c.name,"count":data.map_or(0, |d| d.files.len()),
                "catalogError":data.and_then(|d| d.error.as_ref()),"refreshed":data.and_then(|d| d.refreshed)})
        }).collect();
        json!({"connected":!servers.is_empty(),"servers":servers,"code":pending.as_ref().map(|p| &p.code),
            "count":servers.iter().map(|s| s["count"].as_u64().unwrap_or(0)).sum::<u64>(),
            "catalogError":servers.iter().find_map(|s| s["catalogError"].as_str())})
    }
    fn save(&self, core: &Core, base: &str, result: Value) -> Result<(), String> {
        let token = result["AccessToken"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Jellyfin didn't return an access token.")?;
        let user = result["User"]["Id"]
            .as_str()
            .filter(|s| valid_id(s))
            .ok_or("Jellyfin didn't return a user ID.")?;
        let name = result["User"]["Name"].as_str().unwrap_or("Jellyfin");
        let key = connections(core)
            .into_iter()
            .find(|c| c.base == base && c.user == user)
            .map(|c| c.key)
            .unwrap_or_else(|| format!("jellyfinConnection:{}", jasktv_engine::random_hex(16)));
        core.link.put_record(
            "st",
            &key,
            json!({"base":base, "token":token, "user":user, "name":name}),
        )?;
        *self.pending.lock().unwrap() = None;
        self.remove_catalog(core, &key);
        Ok(())
    }
    fn remove_catalog(&self, core: &Core, key: &str) {
        let conns = connections(core);
        let mut catalog = self.catalog.write().unwrap();
        let old = catalog.remove(key);
        // Only removing files that were visible under the current connections changes the
        // derived snapshot; credential/key changes already alter revision()'s connection hash.
        let changed = old.as_ref().is_some_and(|d| {
            !d.files.is_empty() && d.connection.as_ref().is_some_and(|c| conns.contains(c))
        });
        if changed {
            self.bump();
        }
    }
    pub(super) fn action(&self, core: &Core, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        let _action = self.actions.lock().unwrap();
        let header = auth(core);
        let v = body
            .and_then(|b| serde_json::from_slice::<Value>(b).ok())
            .unwrap_or(Value::Null);
        let result: Result<Value, String> = (|| match action {
            "password" => {
                let base = address(v["address"].as_str().unwrap_or(""))?;
                let user = v["username"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Enter your Jellyfin username.")?;
                let password = v["password"].as_str().unwrap_or("");
                let auth = post(
                    &header,
                    &base,
                    "/Users/AuthenticateByName",
                    json!({"Username":user,"Pw":password}),
                )?;
                self.save(core, &base, auth)?;
                self.refresh(core);
                Ok(self.status(core))
            }
            "quick-start" => {
                let base = address(v["address"].as_str().unwrap_or(""))?;
                let r = post(&header, &base, "/QuickConnect/Initiate", json!({}))
                    .or_else(|_| get(&header, &base, "/QuickConnect/Initiate", None))?;
                let secret = r["Secret"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("Jellyfin didn't return a Quick Connect secret.")?;
                let code = r["Code"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("Jellyfin didn't return a Quick Connect code.")?;
                *self.pending.lock().unwrap() = Some(Pending {
                    base,
                    secret: secret.to_string(),
                    code: code.to_string(),
                });
                Ok(self.status(core))
            }
            "quick-check" => {
                let (base, secret) = {
                    let p = self.pending.lock().unwrap();
                    let p = p.as_ref().ok_or("Start Quick Connect first.")?;
                    (p.base.clone(), p.secret.clone())
                };
                let r = get(
                    &header,
                    &base,
                    &format!(
                        "/QuickConnect/Connect?secret={}",
                        crate::search::enc(&secret)
                    ),
                    None,
                )?;
                if r["Authenticated"] == true {
                    let auth = post(
                        &header,
                        &base,
                        "/Users/AuthenticateWithQuickConnect",
                        json!({"Secret":secret}),
                    )?;
                    self.save(core, &base, auth)?;
                    self.refresh(core);
                }
                Ok(self.status(core))
            }
            "disconnect" => {
                let key = v["key"]
                    .as_str()
                    .ok_or("Choose a Jellyfin server to disconnect.")?;
                if !connections(core).iter().any(|c| c.key == key) {
                    return Err("Unknown Jellyfin server.".into());
                }
                core.link.remove_and_share("st", key, |_| {})?;
                self.remove_catalog(core, key);
                Ok(self.status(core))
            }
            "refresh" => {
                self.refresh(core);
                Ok(self.status(core))
            }
            "quick-cancel" => {
                *self.pending.lock().unwrap() = None;
                Ok(self.status(core))
            }
            _ => Err("Unknown Jellyfin action.".into()),
        })();
        // The client displays Jellyfin's diagnostic without exposing request headers or tokens.
        match result {
            Ok(v) => (200, v),
            Err(e) => (200, json!({"error":e})),
        }
    }
    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// Catalog file revision for derived-snapshot caching: bumped only when the files visible to
    /// the current connections change (positions/errors/refreshed timestamps don't). Mixed with a
    /// hash of the current connections (files() filters by them, so a settings change alters the
    /// file list even before the next refresh).
    pub(super) fn revision(&self, core: &Core) -> u64 {
        let conns = connections(core);
        self.revision
            .load(Ordering::Relaxed)
            .wrapping_add(connection_revision(&conns))
    }

    pub(super) fn files(&self, core: &Core) -> Vec<MediaFile> {
        let connections = connections(core);
        let catalog = self.catalog.read().unwrap();
        connections
            .iter()
            .filter_map(|c| {
                catalog
                    .get(&c.key)
                    .filter(|d| d.connection.as_ref() == Some(c))
            })
            .flat_map(|d| d.files.iter().cloned())
            .collect()
    }
    pub(super) fn contains(&self, core: &Core, id: &str) -> bool {
        let Some((c, _)) = item_connection(core, id) else {
            return false;
        };
        self.catalog.read().unwrap().get(&c.key).is_some_and(|d| {
            d.connection.as_ref() == Some(&c) && d.files.iter().any(|f| f.id == id)
        })
    }
    pub(super) fn positions(&self, core: &Core) -> serde_json::Map<String, Value> {
        let connections = connections(core);
        let catalog = self.catalog.read().unwrap();
        connections
            .iter()
            .filter_map(|c| {
                catalog
                    .get(&c.key)
                    .filter(|d| d.connection.as_ref() == Some(c))
            })
            .flat_map(|d| d.positions.iter().map(|(k, v)| (k.clone(), v.clone())))
            .collect()
    }
    /// The background round, every 30 seconds. Reading a library is the whole of it, 200 titles at a time, so that's done
    /// when a server was added or changed or didn't answer, else every five minutes, and never while something plays.
    pub(super) fn keep(&self, core: &Core, read: &mut Option<(Vec<Connection>, Instant)>) {
        let now = connections(core);
        let same = read.as_ref().is_some_and(|(before, _)| *before == now);
        let recent = read.as_ref().is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(300));
        if same && (recent || crate::skips::playback_wanted()) {
            return;
        }
        self.refresh(core);
        let failed = self.catalog.read().unwrap().values().any(|c| c.error.is_some());
        *read = (!failed).then(|| (now, Instant::now()));
    }

    pub(super) fn refresh(&self, core: &Core) {
        let _refresh = self.refresh_lock.lock().unwrap();
        let connections = connections(core);
        self.catalog
            .write()
            .unwrap()
            .retain(|key, _| connections.iter().any(|c| &c.key == key));
        for c in &connections {
            self.restore(c);
        }
        for c in connections {
            self.refresh_connection(core, c);
        }
    }
    fn refresh_connection(&self, core: &Core, c: Connection) {
        let header = auth(core);
        let fetch = |kind: &str| -> Result<Vec<Value>, String> {
            let mut items = Vec::new();
            loop {
                let path = format!("/Users/{}/Items?Recursive=true&IncludeItemTypes={kind}&Fields=ProviderIds,Overview,Genres,Path,MediaSources,DateCreated&EnableUserData=true&StartIndex={}&Limit=200", c.user, items.len());
                let page = get(&header, &c.base, &path, Some(&c.token))?;
                let batch = page["Items"]
                    .as_array()
                    .ok_or("Invalid Jellyfin catalogue.")?;
                let count = batch.len();
                items.extend(batch.iter().cloned());
                if count < 200 || items.len() >= 100_000 {
                    break;
                }
            }
            Ok(items)
        };
        let (shows, videos) = match fetch("Series")
            .and_then(|shows| fetch("Movie,Episode,Video").map(|videos| (shows, videos)))
        {
            Ok(items) => items,
            Err(error) => {
                let mut catalog = self.catalog.write().unwrap();
                if connections(core).contains(&c) {
                    self.record_error_locked(&mut catalog, &c, error);
                }
                return;
            }
        };
        let by_id: HashMap<&str, &Value> = shows
            .iter()
            .filter_map(|v| Some((v["Id"].as_str()?, v)))
            .collect();
        let mut files = Vec::new();
        let mut positions = serde_json::Map::new();
        for v in videos {
            let Some(id) = v["Id"].as_str().filter(|s| valid_id(s)) else {
                continue;
            };
            let episode = v["Type"] == "Episode";
            let series = v["SeriesId"].as_str().and_then(|id| by_id.get(id)).copied();
            let source = series.unwrap_or(&v);
            let title = source["Name"].as_str().unwrap_or("Untitled").to_string();
            let tmdb = source["ProviderIds"]["Tmdb"]
                .as_str()
                .and_then(|s| s.parse::<i64>().ok());
            let filename = v["Path"]
                .as_str()
                .and_then(|p| p.rsplit(['/', '\\']).next())
                .unwrap_or("video.mp4");
            let mut f = MediaFile::default();
            f.id = format!("{}{id}", prefix(&c));
            f.path = filename.to_string();
            f.kind = if episode { "episode" } else { "movie" }.into();
            f.guess_title = title.clone();
            f.title = Some(title);
            f.tmdb = tmdb;
            f.year = source["ProductionYear"]
                .as_i64()
                .and_then(|y| i32::try_from(y).ok());
            f.season = v["ParentIndexNumber"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok());
            f.episode = v["IndexNumber"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok());
            f.ep_title = episode.then(|| v["Name"].as_str().unwrap_or("").to_string());
            f.ep_overview = if episode {
                v["Overview"].as_str().map(str::to_string)
            } else {
                None
            };
            f.added = date_ms(&v["DateCreated"]).unwrap_or(0);
            let duration = v["RunTimeTicks"].as_i64().unwrap_or(0) / 10_000;
            f.duration = (duration > 0).then_some(duration as f64 / 1000.0);
            let data = &v["UserData"];
            let position = data["PlaybackPositionTicks"].as_i64().unwrap_or(0) / 10_000;
            if let Some(t) = date_ms(&data["LastPlayedDate"]) {
                positions.insert(format!("own:{}", f.id), json!({
                    "p": if data["Played"] == true && position == 0 { duration } else { position },
                    "d": duration, "t": t
                }));
            }
            f.overview = source["Overview"].as_str().map(str::to_string);
            if let Some(image_id) = source["Id"].as_str().filter(|s| valid_id(s)) {
                if source["ImageTags"]["Primary"].is_string() {
                    f.poster = Some(format!("/img/jellyfin/{}{image_id}/Primary", prefix(&c)));
                }
                if source["BackdropImageTags"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
                {
                    f.backdrop = Some(format!("/img/jellyfin/{}{image_id}/Backdrop", prefix(&c)));
                }
            }
            if episode && v["ImageTags"]["Primary"].is_string() {
                f.still = Some(format!("/img/jellyfin/{}{id}/Primary", prefix(&c)));
            }
            f.size = v["MediaSources"][0]["Size"].as_u64().unwrap_or(0);
            if let Some(video) = v["MediaSources"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|source| source["MediaStreams"].as_array().into_iter().flatten())
                .filter(|stream| stream["Type"] == "Video")
                .max_by_key(|stream| stream["Width"].as_i64().unwrap_or(0))
            {
                f.video_width = video["Width"].as_i64();
                f.video_height = video["Height"].as_i64();
            }
            f.rating = source["CommunityRating"].as_f64();
            f.genres = source["Genres"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            files.push(f);
        }
        let data = Catalog {
            connection: Some(c.clone()),
            files,
            positions,
            error: None,
            refreshed: Some(super::now_ms()),
        };
        self.publish_refresh(core, &c, data);
    }

    /// Publish a fetched catalogue under a short write lock, then write its cache outside the lock
    /// only when files or positions changed (refreshed-only awaits do not rewrite disk). The cache
    /// encoding is also outside the lock. refresh_lock serialises refreshes, and the live
    /// connection check is repeated under the write lock so disconnect/save cannot be overwritten.
    fn publish_refresh(&self, core: &Core, c: &Connection, data: Catalog) {
        let mut data = Some(data);
        let mut encoded: Option<Vec<u8>> = None;
        let mut encoded_attempted = false;
        loop {
            let persist_needed = {
                let catalog = self.catalog.read().unwrap();
                if !connections(core).contains(c) {
                    return;
                }
                let old = catalog
                    .get(&c.key)
                    .filter(|d| d.connection.as_ref() == Some(c));
                needs_cache_write(old, data.as_ref().unwrap())
            };
            if persist_needed && !encoded_attempted {
                encoded = Self::encode_cache(data.as_ref().unwrap());
                encoded_attempted = true;
            }
            let mut catalog = self.catalog.write().unwrap();
            if !connections(core).contains(c) {
                return;
            }
            let old = catalog
                .get(&c.key)
                .filter(|d| d.connection.as_ref() == Some(c));
            let persist_now = needs_cache_write(old, data.as_ref().unwrap());
            if persist_now && !encoded_attempted {
                drop(catalog);
                continue;
            }
            let next = data.take().unwrap();
            self.install_catalog_locked(&mut catalog, c, next);
            drop(catalog);
            if persist_now {
                if let Some(bytes) = encoded.as_deref() {
                    self.write_cache(c, bytes);
                }
            }
            return;
        }
    }

    fn negotiate(&self, core: &Core, c: &Connection, item: &str, full_id: &str) -> Playback {
        if let Some(p) = self
            .playback
            .lock()
            .unwrap()
            .get(full_id)
            .filter(|p| &p.connection == c && p.at.elapsed() < Duration::from_secs(3600))
            .cloned()
        {
            return p;
        }
        let header = auth(core);
        let reply = get(
            &header,
            &c.base,
            &format!("/Items/{item}/PlaybackInfo?UserId={}", c.user),
            Some(&c.token),
        );
        let answered = reply.is_ok();
        let reply = reply.unwrap_or(Value::Null);
        let source = reply["MediaSources"].as_array().and_then(|sources| {
            sources
                .iter()
                .find(|s| s["SupportsDirectPlay"] == true)
                .or_else(|| sources.first())
        });
        let p = Playback {
            connection: c.clone(),
            source: source
                .and_then(|s| s["Id"].as_str())
                .filter(|s| valid_id(s))
                .unwrap_or(item)
                .to_string(),
            session: reply["PlaySessionId"].as_str().map(str::to_string),
            transcode: source.is_some_and(|s| {
                s["SupportsDirectPlay"] == false
                    && s["SupportsDirectStream"] == false
                    && s["SupportsTranscoding"] == true
            }),
            at: Instant::now(),
        };
        // Without an answer this is a guess: the next request asks again.
        if answered {
            self.playback.lock().unwrap().insert(full_id.to_string(), p.clone());
        }
        p
    }

    /// Where the server that has this item is; `None` when none has.
    pub(super) fn base(&self, core: &Core, id: &str) -> Option<String> {
        self.contains(core, id).then(|| item_connection(core, id).map(|(c, _)| c.base)).flatten()
    }

    /// Relay range requests without placing the Jellyfin token in player URLs.
    pub(super) fn serve(&self, core: &Core, request: tiny_http::Request, id: &str) {
        let Some((c, item)) = item_connection(core, id) else {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        };
        if !self.contains(core, id) {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        }
        let id = item;
        let full_id = format!("{}{id}", prefix(&c));
        let playback = self.negotiate(core, &c, &id, &full_id);
        let url = if playback.transcode {
            format!("{}/Videos/{id}/stream.mp4?static=false&MediaSourceId={}&VideoCodec=h264&AudioCodec=aac", c.base, playback.source)
        } else {
            format!(
                "{}/Videos/{id}/stream?static=true&MediaSourceId={}",
                c.base, playback.source
            )
        };
        let auth = format!("{}, Token=\"{}\"", auth(core), c.token);
        static STREAM_AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let http = STREAM_AGENT.get_or_init(|| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(4))
                .timeout_read(Duration::from_secs(30))
                .build()
        });
        let mut upstream = http
            .request(request.method().as_str(), &url)
            .set("Authorization", &auth)
            .set("Accept-Encoding", "identity");
        for name in ["Range", "If-Range"] {
            if let Some(h) = request.headers().iter().find(|h| h.field.equiv(name)) {
                upstream = upstream.set(name, h.value.as_str());
            }
        }
        let response = match upstream.call() {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(_) => {
                let _ = request.respond(tiny_http::Response::empty(502));
                return;
            }
        };
        let status = response.status();
        if !matches!(status, 200 | 206 | 416) {
            let _ = request.respond(tiny_http::Response::empty(if status == 404 {
                404
            } else {
                502
            }));
            return;
        }
        let length = response
            .header("Content-Length")
            .and_then(|s| s.parse::<usize>().ok());
        let headers = ["Content-Type", "Content-Range", "Accept-Ranges"]
            .into_iter()
            .filter_map(|name| tiny_http::Header::from_bytes(name, response.header(name)?).ok())
            .collect();
        let reply = tiny_http::Response::new(tiny_http::StatusCode(status), headers, response.into_reader(), length, None);
        crate::library::on_its_own(request, move |request| {
            let _ = request.respond(reply);
        });
    }

    pub(super) fn image(&self, core: &Core, request: tiny_http::Request, id: &str, kind: &str) {
        if !matches!(kind, "Primary" | "Backdrop") {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        }
        let Some((c, id)) =
            item_connection(core, id).or_else(|| item_connection(core, &format!("jf-{id}")))
        else {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        };
        let auth = format!("{}, Token=\"{}\"", auth(core), c.token);
        let r = agent()
            .get(&format!("{}/Items/{id}/Images/{kind}", c.base))
            .set("Authorization", &auth)
            .call();
        let Ok(r) = r else {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        };
        let content_type = r
            .header("Content-Type")
            .unwrap_or("application/octet-stream")
            .to_string();
        let length = r
            .header("Content-Length")
            .and_then(|s| s.parse::<usize>().ok());
        let headers = tiny_http::Header::from_bytes("Content-Type", content_type)
            .ok()
            .into_iter()
            .collect();
        let _ = request.respond(tiny_http::Response::new(
            tiny_http::StatusCode(200),
            headers,
            r.into_reader(),
            length,
            None,
        ));
    }

    /// Position writes are already ordered by Rune. Keep the Jellyfin reports ordered too,
    /// without making the player wait for the network.
    pub(super) fn report(&self, core: &Core, id: &str, milliseconds: i64, final_: bool) {
        let Some((c, item)) = item_connection(core, id) else {
            return;
        };
        let playback = self
            .playback
            .lock()
            .unwrap()
            .get(id)
            .filter(|p| p.connection == c)
            .cloned();
        if final_ {
            self.playback.lock().unwrap().remove(id);
        }
        let id = item;
        let mut sender = self.reports.lock().unwrap();
        let queue = sender.get_or_insert_with(|| {
            let queue = Arc::new(ReportQueue::default());
            let worker = queue.clone();
            std::thread::spawn(move || {
                let mut active: Option<(Connection, String)> = None;
                loop {
                    let report = {
                        let mut entries = worker.entries.lock().unwrap();
                        while entries.is_empty() { entries = worker.ready.wait(entries).unwrap(); }
                        entries.pop_front().unwrap()
                    };
                    let c = &report.connection;
                    let identity = (c.clone(), report.id.clone());
                    let auth = format!("{}, Token=\"{}\"", report.auth, c.token);
                    let mut payload = json!({"ItemId":report.id,"PositionTicks":report.ticks,"PlayMethod":"DirectPlay"});
                    if let Some(p) = report.playback {
                        payload["MediaSourceId"] = json!(p.source);
                        payload["PlaySessionId"] = json!(p.session);
                        if p.transcode { payload["PlayMethod"] = json!("Transcode"); }
                    }
                    let send = |path: &str| agent().post(&format!("{}{path}", c.base)).set("Authorization", &auth).send_json(payload.clone()).is_ok();
                    let started = active.as_ref() == Some(&identity) || send("/Sessions/Playing");
                    if started { active = Some(identity); }
                    let path = if report.final_ { "/Sessions/Playing/Stopped" } else { "/Sessions/Playing/Progress" };
                    let mut success = started && send(path);
                    if report.final_ {
                        for _ in 0..3 {
                            if success { break; }
                            std::thread::sleep(Duration::from_secs(2));
                            success = send(path);
                        }
                        active = None;
                    }
                    if !success { eprintln!("Jellyfin playback report failed"); }
                }
            });
            queue
        });
        let mut entries = queue.entries.lock().unwrap();
        let report = Report {
            playback,
            auth: auth(core),
            connection: c,
            id: id.to_string(),
            ticks: milliseconds.max(0).saturating_mul(10_000),
            final_,
        };
        if let Some(last) = entries.back_mut() {
            if !last.final_ && last.connection == report.connection && last.id == report.id {
                *last = report;
                queue.ready.notify_one();
                return;
            }
        }
        entries.push_back(report);
        queue.ready.notify_one();
    }
}

fn date_ms(value: &Value) -> Option<i64> {
    let date = time::OffsetDateTime::parse(
        value.as_str()?,
        &time::format_description::well_known::Rfc3339,
    )
    .ok()?;
    i64::try_from(date.unix_timestamp_nanos() / 1_000_000).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    fn conn(token: &str) -> Connection {
        Connection {
            key: "jellyfinConnection:abc".into(),
            base: "http://jf".into(),
            token: token.into(),
            user: "0123456789abcdef0123456789abcdef".into(),
            name: "Jellyfin".into(),
        }
    }

    fn file(id: &str, title: &str) -> MediaFile {
        MediaFile {
            id: id.into(),
            path: format!("{title}.mkv"),
            title: Some(title.into()),
            ..Default::default()
        }
    }

    fn catalog(
        c: &Connection,
        files: Vec<MediaFile>,
        positions: Map<String, Value>,
        refreshed: i64,
    ) -> Catalog {
        Catalog {
            connection: Some(c.clone()),
            files,
            positions,
            error: None,
            refreshed: Some(refreshed),
        }
    }

    #[test]
    fn revisions_ignore_identical_error_and_position_only_refreshes() {
        let jf = Jellyfin::new(std::path::PathBuf::from("unused-jellyfin-cache"));
        let c = conn("token-a");
        let rev = || jf.revision.load(Ordering::Relaxed);
        assert_eq!(rev(), 0);
        {
            let mut cat = jf.catalog.write().unwrap();
            assert!(jf.install_catalog_locked(
                &mut cat,
                &c,
                catalog(&c, vec![file("jf-1", "Alpha")], Map::new(), 1)
            ));
        }
        assert_eq!(rev(), 1);
        // Identical files, new refreshed timestamp: no bump.
        {
            let mut cat = jf.catalog.write().unwrap();
            assert!(!jf.install_catalog_locked(
                &mut cat,
                &c,
                catalog(&c, vec![file("jf-1", "Alpha")], Map::new(), 2)
            ));
        }
        assert_eq!(rev(), 1);
        // Position-only refresh updates positions but not the file revision.
        let mut positions = Map::new();
        positions.insert("own:jf-1".into(), json!({"p": 1000, "d": 60000, "t": 5}));
        {
            let mut cat = jf.catalog.write().unwrap();
            assert!(!jf.install_catalog_locked(
                &mut cat,
                &c,
                catalog(&c, vec![file("jf-1", "Alpha")], positions, 3)
            ));
        }
        assert_eq!(rev(), 1);
        {
            let cat = jf.catalog.read().unwrap();
            assert_eq!(cat[&c.key].positions["own:jf-1"]["p"], 1000);
        }
        // Errors update status but keep files and do not bump.
        {
            let mut cat = jf.catalog.write().unwrap();
            jf.record_error_locked(&mut cat, &c, "offline".into());
        }
        assert_eq!(rev(), 1);
        {
            let cat = jf.catalog.read().unwrap();
            assert_eq!(cat[&c.key].error.as_deref(), Some("offline"));
            assert_eq!(cat[&c.key].files.len(), 1);
        }
        // Changed file content bumps.
        {
            let mut cat = jf.catalog.write().unwrap();
            let previous = catalog(&c, vec![file("jf-1", "Alpha")], Map::new(), 4);
            let identical = catalog(&c, vec![file("jf-1", "Alpha")], Map::new(), 5);
            assert!(
                !needs_cache_write(Some(&previous), &identical),
                "unchanged files+positions skip the cache write"
            );
            let mut moved_positions = Map::new();
            moved_positions.insert("own:jf-1".into(), json!({"p": 1000, "d": 60000, "t": 6}));
            assert!(
                needs_cache_write(
                    Some(&previous),
                    &catalog(&c, vec![file("jf-1", "Alpha")], moved_positions, 6)
                ),
                "position changes persist"
            );
            assert!(
                needs_cache_write(None, &identical),
                "first snapshot persists"
            );
            assert!(jf.install_catalog_locked(
                &mut cat,
                &c,
                catalog(&c, vec![file("jf-1", "Beta")], Map::new(), 4)
            ));
            assert!(
                needs_cache_write(
                    Some(&previous),
                    &catalog(&c, vec![file("jf-1", "Beta")], Map::new(), 4)
                ),
                "file changes persist"
            );
        }
        assert_eq!(rev(), 2);
    }

    #[test]
    fn cache_encoding_roundtrips_visible_fields() {
        let c = conn("token-a");
        let mut positions = Map::new();
        positions.insert("own:jf-1".into(), json!({"p": 1000, "d": 60000, "t": 5}));
        let data = catalog(&c, vec![file("jf-1", "Alpha")], positions, 7);
        let bytes = Jellyfin::encode_cache(&data).expect("cache encodes");
        let saved: CachedCatalog = serde_json::from_slice(&bytes).expect("cache decodes");
        assert_eq!(saved.files.len(), 1);
        assert_eq!(saved.files[0].id, "jf-1");
        assert_eq!(saved.positions["own:jf-1"]["p"], 1000);
        assert_eq!(saved.refreshed, Some(7));
    }

    #[test]
    fn connection_changes_still_invalidate_derived_revision() {
        let a = conn("token-a");
        let base = connection_revision(std::slice::from_ref(&a));
        assert_eq!(base, connection_revision(std::slice::from_ref(&a)));
        let token_changed = conn("token-b");
        assert_ne!(
            base,
            connection_revision(std::slice::from_ref(&token_changed)),
            "token change invalidates"
        );
        let mut key_changed = conn("token-a");
        key_changed.key = "jellyfinConnection:other".into();
        assert_ne!(
            base,
            connection_revision(std::slice::from_ref(&key_changed)),
            "key change invalidates"
        );
        let mut base_changed = conn("token-a");
        base_changed.base = "http://other".into();
        assert_ne!(
            base,
            connection_revision(std::slice::from_ref(&base_changed)),
            "address change invalidates"
        );
        let mut name_changed = conn("token-a");
        name_changed.name = "Renamed".into();
        assert_ne!(
            base,
            connection_revision(std::slice::from_ref(&name_changed)),
            "name change invalidates (files filter compares Connection)"
        );
        assert_ne!(base, connection_revision(&[]), "disconnect invalidates");
    }
}
