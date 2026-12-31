//! Shared media-server layer: kinds, connections, catalogue cache and the Jellyfin-compatible shared adapter.

mod emby;
mod plex;
mod silo;
use super::{owned_files_changed, same_media_files};
use crate::link::Link;
use crate::media::MediaFile;
use crate::messages;
use crate::Core;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

/// The media servers zedTV can talk to. Prefixes keep every existing Jellyfin key, position and source
/// preference untouched, and are mutually exclusive so an item id names exactly one server kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Jellyfin,
    Emby,
    Silo,
    Plex,
}
impl Kind {
    pub(super) const ALL: [Kind; 4] = [Kind::Jellyfin, Kind::Emby, Kind::Silo, Kind::Plex];
    pub(super) fn prefix(self) -> &'static str {
        match self {
            Kind::Jellyfin => "jf-",
            Kind::Emby => "emby-",
            Kind::Silo => "silo-",
            Kind::Plex => "plex-",
        }
    }
    pub(super) fn setting(self) -> &'static str {
        match self {
            Kind::Jellyfin => "jellyfinConnection",
            Kind::Emby => "embyConnection",
            Kind::Silo => "siloConnection",
            Kind::Plex => "plexConnection",
        }
    }
    pub(super) fn origin(self) -> &'static str {
        match self {
            Kind::Jellyfin => "jellyfin",
            Kind::Emby => "emby",
            Kind::Silo => "silo",
            Kind::Plex => "plex",
        }
    }
    pub(super) fn label(self) -> &'static str {
        match self {
            Kind::Jellyfin => "Jellyfin",
            Kind::Emby => "Emby",
            Kind::Silo => "Silo",
            Kind::Plex => "Plex",
        }
    }
    pub(super) fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.origin() == s)
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Connection {
    pub(super) key: String,
    pub(super) base: String,
    pub(super) token: String,
    pub(super) user: String,
    pub(super) name: String,
}

#[cfg(test)]
thread_local! {
    static CONNECTION_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RESOLVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ADAPTER_SNAPSHOTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SETTINGS_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Clone for Connection {
    fn clone(&self) -> Self {
        #[cfg(test)]
        CONNECTION_CLONES.with(|c| c.set(c.get() + 1));
        Connection {
            key: self.key.clone(),
            base: self.base.clone(),
            token: self.token.clone(),
            user: self.user.clone(),
            name: self.name.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) connection: Option<Connection>,
    pub(super) files: Vec<MediaFile>,
    pub(super) positions: serde_json::Map<String, Value>,
    pub(super) error: Option<String>,
    pub(super) refreshed: Option<i64>,
}

/// What a media-server protocol supplies; `Servers` owns connections, catalogue storage and caching.
pub(super) trait ServerAdapter: Send + Sync {
    fn kind(&self) -> Kind;
    fn refresh(&self, core: &Core, conn: &Connection) -> Result<Catalog, String>;
    fn headers(&self, core: &Core, conn: &Connection) -> Vec<(String, String)>;
    /// The upstream stream URL and whether it is a transcode (relayed with `headers`, never given to the player).
    fn stream_url(&self, core: &Core, conn: &Connection, item: &str) -> (String, bool);
    /// Upstream image URL for `<item>` or `<item>/<Primary|Backdrop>`, fetched with `headers`.
    fn image_url(&self, conn: &Connection, id: &str) -> String;
    fn report(&self, core: &Core, conn: &Connection, id: &str, ms: i64, final_: bool);
    /// Runs an action against the server and returns `(status, json)`. On success it may include
    /// `"refresh": true` to have `Servers` reload the catalogue and merge other fields into its status.
    fn action(&self, core: &Core, action: &str, body: Option<&[u8]>) -> (u16, Value);
}

#[derive(Clone)]
pub(super) struct Dialect {
    pub(super) kind: Kind,
    pub(super) label: &'static str,
    /// API path prefix: "" for Jellyfin/Silo, "/emby" for Emby.
    pub(super) api_base: &'static str,
    /// Authorization header value; `Some(conn)` after sign-in so Emby can include UserId.
    pub(super) auth: fn(&Core, Option<&Connection>) -> String,
    /// Header carrying the token: "Authorization" means append `, Token="..."`; Emby uses X-Emby-Token.
    pub(super) token_header: &'static str,
    pub(super) quick_connect: bool,
    /// Include the server's `/activate` URL with a Quick Connect code (Silo).
    pub(super) activate: bool,
}
impl Dialect {
    pub(super) fn jellyfin() -> Self {
        Self {
            kind: Kind::Jellyfin,
            label: "Jellyfin",
            api_base: "",
            auth: media_browser_auth,
            token_header: "Authorization",
            quick_connect: true,
            activate: false,
        }
    }
}

pub(super) fn media_browser_auth(core: &Core, _conn: Option<&Connection>) -> String {
    format!("MediaBrowser Client=\"jaskTV\", Device=\"jaskTV\", DeviceId=\"jasktv-{}\", Version=\"1.0\"", core.link.installation_tag())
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

/// Shared Jellyfin/Emby/Silo implementation: protocol differences live in `Dialect`.
pub(super) struct Compat {
    dialect: Dialect,
    pending: Mutex<Option<Pending>>,
    playback: Mutex<HashMap<String, Playback>>,
    reports: Mutex<Option<Arc<ReportQueue>>>,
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
fn checked_address<'a>(input: &'a str, label: &str) -> Result<&'a str, String> {
    let input = input.trim().trim_end_matches('/');
    if !(input.starts_with("http://") || input.starts_with("https://"))
        || input.contains(['?', '#', '@', '\r', '\n', ' '])
    {
        return Err(format!("Enter a full {label} address beginning with http:// or https://."));
    }
    Ok(input)
}
pub(super) fn address(input: &str, label: &str) -> Result<String, String> {
    checked_address(input, label).map(str::to_string)
}
fn valid_item(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}
fn valid_user(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && s.bytes().all(|c| c.is_ascii_graphic() && !matches!(c, b'/' | b'?' | b'%' | b'&' | b'='))
}
fn connection_fields<'a>(kind: Kind, key: &'a str, v: &'a Value) -> Option<(&'a str, &'a str, &'a str, &'a str, &'a str)> {
    let base = checked_address(v["base"].as_str()?, kind.label()).ok()?;
    let token = v["token"].as_str()?;
    let user = v["user"].as_str()?;
    if token.is_empty() || !valid_user(user) {
        return None;
    }
    Some((key, base, token, user, v["name"].as_str().unwrap_or(kind.label())))
}
pub(super) fn connections(link: &Link, kind: Kind) -> Vec<Connection> {
    let setting = kind.setting();
    let with_colon = format!("{setting}:");
    link.synced(|s| {
        // Settings hold years of sync marks and other records; only the keys from this connection's name on are ours.
        s.settings
            .range(setting.to_string()..)
            .inspect(|_| {
                #[cfg(test)]
                SETTINGS_SCANNED.with(|c| c.set(c.get() + 1));
            })
            .take_while(|(key, _)| key.starts_with(setting))
            .filter_map(|(key, v)| {
                if key != setting && !key.starts_with(&with_colon) {
                    return None;
                }
                let (key, base, token, user, name) = connection_fields(kind, key, v)?;
                Some(Connection {
                    key: key.to_string(),
                    base: base.to_string(),
                    token: token.to_string(),
                    user: user.to_string(),
                    name: name.to_string(),
                })
            })
            .collect()
    })
}
pub(super) fn prefix(kind: Kind, c: &Connection) -> String {
    let setting = kind.setting();
    if c.key == setting {
        kind.prefix().into()
    } else {
        let trimmed = c.key.trim_start_matches(&format!("{setting}:"));
        format!("{}{}-", kind.prefix(), trimmed)
    }
}
fn get_json(dialect: &Dialect, auth: &str, base: &str, path: &str, token: Option<&str>) -> Result<Value, String> {
    let url = format!("{}{}{}", base, dialect.api_base, path);
    let mut req = agent().get(&url);
    if dialect.token_header == "Authorization" {
        let a = token.map(|t| format!("{auth}, Token=\"{t}\"")).unwrap_or_else(|| auth.to_string());
        req = req.set("Authorization", &a);
    } else {
        req = req.set("Authorization", auth);
        if let Some(t) = token {
            req = req.set(dialect.token_header, t);
        }
    }
    req.call()
        .map_err(|_| format!("Couldn't reach {} or it rejected the request.", dialect.label))?
        .into_json()
        .map_err(|_| format!("{} returned an unreadable response.", dialect.label))
}
fn post_json(dialect: &Dialect, auth: &str, base: &str, path: &str, data: Value) -> Result<Value, String> {
    let url = format!("{}{}{}", base, dialect.api_base, path);
    agent()
        .post(&url)
        .set("Authorization", auth)
        .send_json(data)
        .map_err(|_| format!("{} couldn't complete that request.", dialect.label))?
        .into_json()
        .map_err(|_| format!("{} returned an unreadable response.", dialect.label))
}

#[derive(serde::Deserialize)]
pub(super) struct CachedCatalog {
    pub(super) files: Vec<MediaFile>,
    pub(super) positions: serde_json::Map<String, Value>,
    pub(super) refreshed: Option<i64>,
}
#[derive(serde::Serialize)]
struct CachedCatalogRef<'a> {
    files: &'a [MediaFile],
    positions: &'a serde_json::Map<String, Value>,
    refreshed: Option<i64>,
}
fn hash_connection(h: &mut impl std::hash::Hasher, key: &str, base: &str, token: &str, user: &str, name: &str) {
    use std::hash::Hash;
    key.hash(h);
    base.hash(h);
    token.hash(h);
    user.hash(h);
    name.hash(h);
}
pub(super) fn connection_revision(conns: &[Connection]) -> u64 {
    use std::hash::Hasher;
    let mut rows = conns.iter().collect::<Vec<_>>();
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // Every field files() filters on: a settings/auth edit must invalidate even before a refresh.
    for c in rows {
        hash_connection(&mut h, &c.key, &c.base, &c.token, &c.user, &c.name);
    }
    h.finish()
}
/// Whether [conn] is still the stored connection, field for field; a changed token or removed server makes it stale.
pub(super) fn connection_current(link: &Link, kind: Kind, conn: &Connection) -> bool {
    connections(link, kind).iter().any(|c| c == conn)
}

/// Whether a successfully fetched catalogue needs a disk cache write: only when files or
/// positions changed (a refreshed-only pass keeps the old persisted timestamp, still non-null).
pub(super) fn needs_cache_write(old: Option<&Catalog>, next: &Catalog) -> bool {
    old.is_none_or(|old| !same_media_files(&old.files, &next.files) || old.positions != next.positions)
}

/// Media servers wired into core. Jellyfin, Emby and Silo use `Compat` with a `Dialect`; adapters
/// only supply their protocol, while connections, cache files and revision live here.
pub(super) struct Servers {
    cache_dir: PathBuf,
    adapters: RwLock<Vec<Arc<dyn ServerAdapter>>>,
    pub(super) catalog: RwLock<HashMap<String, Catalog>>,
    refresh_lock: Mutex<()>,
    actions: Mutex<()>,
    /// Bumped whenever a catalog entry is replaced or removed (see revision()).
    pub(super) revision: AtomicU64,
}

impl Servers {
    fn empty(cache_dir: PathBuf) -> Self {
        Self {
            cache_dir,
            adapters: Default::default(),
            catalog: RwLock::new(HashMap::new()),
            refresh_lock: Mutex::new(()),
            actions: Mutex::new(()),
            revision: AtomicU64::new(0),
        }
    }
    pub(super) fn new(cache_dir: PathBuf) -> Self {
        let mut servers = Self::empty(cache_dir);
        let adapter: Arc<dyn ServerAdapter> = Arc::new(Compat::new(Dialect::jellyfin()));
        servers.register(adapter);
        servers
    }
    /// Every media-server kind core knows: Jellyfin, Emby and Silo share Compat; Plex has its own adapter.
    pub(super) fn all(cache_dir: PathBuf) -> Self {
        let mut servers = Self::new(cache_dir);
        servers.register(emby::adapter());
        servers.register(silo::adapter());
        servers.register(plex::adapter());
        servers
    }
    pub(super) fn with_adapter(cache_dir: PathBuf, adapter: Arc<dyn ServerAdapter>) -> Self {
        let mut servers = Self::empty(cache_dir);
        servers.register(adapter);
        servers
    }
    pub(super) fn register(&self, adapter: Arc<dyn ServerAdapter>) {
        let kind = adapter.kind();
        let mut all = self.adapters.write().unwrap();
        match all.iter_mut().find(|a| a.kind() == kind) {
            Some(slot) => *slot = adapter,
            None => all.push(adapter),
        }
    }

    fn adapters(&self) -> Vec<Arc<dyn ServerAdapter>> {
        #[cfg(test)]
        ADAPTER_SNAPSHOTS.with(|c| c.set(c.get() + 1));
        self.adapters.read().unwrap().clone()
    }
    fn adapter(&self, kind: Kind) -> Option<Arc<dyn ServerAdapter>> {
        self.adapters().iter().find(|a| a.kind() == kind).cloned()
    }
    fn all_connections(&self, link: &Link) -> Vec<Connection> {
        self.adapters().iter().flat_map(|a| connections(link, a.kind())).collect()
    }
    fn resolve(&self, link: &Link, id: &str) -> Option<(Kind, Arc<dyn ServerAdapter>, Connection, String)> {
        #[cfg(test)]
        RESOLVES.with(|c| c.set(c.get() + 1));
        link.synced(|s| {
            let adapters = self.adapters();
            let mut best: Option<(usize, usize, Kind, &str, &str)> = None;
            for (index, adapter) in adapters.iter().enumerate() {
                let kind = adapter.kind();
                let setting = kind.setting();
                for (key, v) in s.settings.range(setting.to_string()..).take_while(|(key, _)| key.starts_with(setting)) {
                    #[cfg(test)]
                    SETTINGS_SCANNED.with(|c| c.set(c.get() + 1));
                    if key != setting && !key.strip_prefix(setting).is_some_and(|rest| rest.starts_with(':')) {
                        continue;
                    }
                    let (len, item) = if key == setting {
                        let Some(item) = id.strip_prefix(kind.prefix()).filter(|item| valid_item(item)) else { continue };
                        (kind.prefix().len(), item)
                    } else {
                        let Some(rest) = id.strip_prefix(kind.prefix()) else { continue };
                        let mut suffix = key.as_str();
                        while let Some(after) = suffix.strip_prefix(setting).and_then(|rest| rest.strip_prefix(':')) {
                            suffix = after;
                        }
                        let Some(item) = rest
                            .strip_prefix(suffix)
                            .and_then(|rest| rest.strip_prefix('-'))
                            .filter(|item| valid_item(item))
                        else {
                            continue;
                        };
                        (kind.prefix().len() + suffix.len() + 1, item)
                    };
                    if best.as_ref().is_some_and(|b| len <= b.0) {
                        continue;
                    }
                    if connection_fields(kind, key, v).is_none() {
                        continue;
                    }
                    best = Some((len, index, kind, key.as_str(), item));
                }
            }
            let (_, index, kind, key, item) = best?;
            let (key, base, token, user, name) = connection_fields(kind, key, s.settings.get(key)?)?;
            let adapter = adapters[index].clone();
            Some((kind, adapter, Connection {
                key: key.to_string(),
                base: base.to_string(),
                token: token.to_string(),
                user: user.to_string(),
                name: name.to_string(),
            }, item.to_string()))
        })
    }
    fn visible_with(&self, c: &Connection, id: &str) -> bool {
        self.catalog.read().unwrap().get(&c.key).is_some_and(|d| {
            d.connection.as_ref() == Some(c) && d.files.iter().any(|f| f.id == id)
        })
    }
    fn resolve_or_404(&self, link: &Link, request: tiny_http::Request, id: &str) -> Option<(tiny_http::Request, Arc<dyn ServerAdapter>, Connection, String)> {
        let Some((_, adapter, c, item)) = self.resolve(link, id) else {
            let _ = request.respond(tiny_http::Response::empty(404));
            return None;
        };
        if !self.visible_with(&c, id) {
            let _ = request.respond(tiny_http::Response::empty(404));
            return None;
        }
        Some((request, adapter, c, item))
    }
    fn cache_path(&self, kind: Kind, c: &Connection) -> PathBuf {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(format!("{}\n{}\n{}", c.base, c.user, c.token));
        self.cache_dir.join(format!("{}-{hash:x}.json", kind.origin()))
    }
    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
    /// Publish a catalogue entry under the write lock, bumping the derived-snapshot revision only
    /// when the files visible to `c` actually change.
    pub(super) fn install_catalog_locked(&self, catalog: &mut HashMap<String, Catalog>, c: &Connection, next: Catalog) -> bool {
        let old = catalog.get(&c.key).filter(|d| d.connection.as_ref() == Some(c));
        let changed = owned_files_changed(old.map(|d| d.files.as_slice()), &next.files);
        catalog.insert(c.key.clone(), next);
        if changed {
            self.bump();
        }
        changed
    }
    /// Record a refresh error, keeping any matching catalogue's files/positions intact. Errors do
    /// not change the derived owned snapshot, so the file revision stays put.
    pub(super) fn record_error_locked(&self, catalog: &mut HashMap<String, Catalog>, c: &Connection, error: String) {
        let data = catalog.entry(c.key.clone()).or_default();
        if data.connection.as_ref() != Some(c) {
            *data = Catalog::default();
        }
        data.connection = Some(c.clone());
        data.error = Some(error);
    }
    pub(super) fn encode_cache(data: &Catalog) -> Option<Vec<u8>> {
        serde_json::to_vec(&CachedCatalogRef {
            files: &data.files,
            positions: &data.positions,
            refreshed: data.refreshed,
        })
        .ok()
    }
    fn restore(&self, kind: Kind, c: &Connection) {
        self.restore_with(kind, c, |path| {
            std::fs::File::open(path)
                .ok()
                .and_then(|file| serde_json::from_reader::<_, CachedCatalog>(file).ok())
        });
    }
    /// Disk I/O and parsing happen without the catalogue lock; only installing the parsed cache takes it.
    fn restore_with(&self, kind: Kind, c: &Connection, read: impl FnOnce(&Path) -> Option<CachedCatalog>) {
        if self.catalog.read().unwrap().get(&c.key).is_some_and(|d| d.connection.as_ref() == Some(c)) {
            return;
        }
        let Some(saved) = read(&self.cache_path(kind, c)) else { return };
        if !saved.files.iter().all(|f| f.id.starts_with(&prefix(kind, c))) {
            return;
        }
        let mut catalog = self.catalog.write().unwrap();
        if catalog.get(&c.key).is_some_and(|d| d.connection.as_ref() == Some(c)) {
            return;
        }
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
    /// Disk I/O happens after the catalogue lock is released.
    fn write_cache(&self, kind: Kind, c: &Connection, bytes: &[u8]) {
        let path = self.cache_path(kind, c);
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
        let mut servers = Vec::new();
        let catalog = self.catalog.read().unwrap();
        for adapter in &self.adapters() {
            let kind = adapter.kind();
            for c in connections(&core.link, kind) {
                let data = catalog.get(&c.key).filter(|d| d.connection.as_ref() == Some(&c));
                servers.push(json!({
                    "kind": kind.origin(), "key": c.key, "address": c.base, "user": c.user, "name": c.name,
                    "count": data.map_or(0, |d| d.files.len()),
                    "refreshed": data.and_then(|d| d.refreshed), "catalogError": data.and_then(|d| d.error.as_ref()),
                }));
            }
        }
        json!({ "servers": servers })
    }
    /// Old Jellyfin-shaped status for one kind, used by `/api/jellyfin` and its action replies.
    pub(super) fn status_kind(&self, core: &Core, kind: Kind) -> Value {
        let connections = connections(&core.link, kind);
        let catalog = self.catalog.read().unwrap();
        let servers: Vec<Value> = connections
            .iter()
            .map(|c| {
                let data = catalog.get(&c.key).filter(|data| data.connection.as_ref() == Some(c));
                json!({
                    "key": c.key, "address": c.base, "name": c.name, "count": data.map_or(0, |d| d.files.len()),
                    "catalogError": data.and_then(|d| d.error.as_ref()), "refreshed": data.and_then(|d| d.refreshed),
                })
            })
            .collect();
        json!({
            "connected": !servers.is_empty(), "servers": servers, "code": null,
            "count": servers.iter().map(|s| s["count"].as_u64().unwrap_or(0)).sum::<u64>(),
            "catalogError": servers.iter().find_map(|s| s["catalogError"].as_str()),
        })
    }
    pub(super) fn action(&self, core: &Core, kind: Kind, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        if action == "discover" {
            return match kind {
                Kind::Jellyfin => super::jellyfin::discover(),
                // Silo has no UDP discovery, and Emby/Plex only add accounts by address.
                _ => (200, json!({ "servers": [] })),
            };
        }
        let Some(adapter) = self.adapter(kind) else {
            return (404, messages::value(messages::MEDIA_SERVER_UNKNOWN, "Unknown media server."));
        };
        let _action = self.actions.lock().unwrap();
        let (code, mut value) = adapter.action(core, action, body);
        if code == 200 && value.get("error").is_none() {
            let refresh = value.get("refresh").and_then(Value::as_bool).unwrap_or(false);
            if let Some(obj) = value.as_object_mut() {
                obj.remove("refresh");
            }
            if refresh {
                self.refresh_kind(core, kind);
            } else {
                self.prune_kind(&core.link, kind);
            }
            let mut status = self.status_kind(core, kind);
            if let (Some(status_obj), Some(extra)) = (status.as_object_mut(), value.as_object()) {
                for (k, v) in extra {
                    status_obj.insert(k.clone(), v.clone());
                }
            }
            return (code, status);
        }
        if let Some(obj) = value.as_object_mut() {
            obj.remove("refresh");
        }
        (code, value)
    }
    fn prune_kind(&self, link: &Link, kind: Kind) {
        let conns = connections(link, kind);
        let prefix = format!("{}:", kind.setting());
        self.catalog.write().unwrap().retain(|key, _| {
            if key != kind.setting() && !key.starts_with(&prefix) {
                return true;
            }
            conns.iter().any(|c| &c.key == key)
        });
    }

    pub(super) fn files(&self, core: &Core) -> Vec<MediaFile> {
        let catalog = self.catalog.read().unwrap();
        let mut out = Vec::new();
        for adapter in &self.adapters() {
            for c in connections(&core.link, adapter.kind()) {
                if let Some(d) = catalog.get(&c.key).filter(|d| d.connection.as_ref() == Some(&c)) {
                    out.extend(d.files.iter().cloned());
                }
            }
        }
        out
    }
    pub(super) fn positions(&self, core: &Core) -> serde_json::Map<String, Value> {
        let catalog = self.catalog.read().unwrap();
        let mut out = serde_json::Map::new();
        for adapter in &self.adapters() {
            for c in connections(&core.link, adapter.kind()) {
                if let Some(d) = catalog.get(&c.key).filter(|d| d.connection.as_ref() == Some(&c)) {
                    for (k, v) in &d.positions {
                        out.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        out
    }
    pub(super) fn contains(&self, core: &Core, id: &str) -> bool {
        self.contains_in(&core.link, id)
    }
    fn contains_in(&self, link: &Link, id: &str) -> bool {
        let Some((_, _, c, _)) = self.resolve(link, id) else {
            return false;
        };
        self.visible_with(&c, id)
    }
    pub(super) fn base(&self, core: &Core, id: &str) -> Option<String> {
        self.base_in(&core.link, id)
    }
    fn base_in(&self, link: &Link, id: &str) -> Option<String> {
        let (_, _, c, _) = self.resolve(link, id)?;
        self.visible_with(&c, id).then_some(c.base)
    }
    /// Catalog file revision for derived-snapshot caching: bumped only when the files visible to
    /// the current connections change (positions/errors/refreshed timestamps don't), mixed with a
    /// hash of the current connections (files() filters by them, so a settings change alters the
    /// file list even before the next refresh).
    pub(super) fn revision(&self, core: &Core) -> u64 {
        self.revision_for(&core.link)
    }
    fn revision_for(&self, link: &Link) -> u64 {
        let hash = link.synced(|s| {
            use std::hash::Hasher;
            let mut h = std::collections::hash_map::DefaultHasher::new();
            let adapters = self.adapters();
            for adapter in &adapters {
                let kind = adapter.kind();
                let setting = kind.setting();
                for (key, v) in s.settings.range(setting.to_string()..).take_while(|(key, _)| key.starts_with(setting)) {
                    #[cfg(test)]
                    SETTINGS_SCANNED.with(|c| c.set(c.get() + 1));
                    if key != setting && !key.strip_prefix(setting).is_some_and(|rest| rest.starts_with(':')) {
                        continue;
                    }
                    if let Some((key, base, token, user, name)) = connection_fields(kind, key, v) {
                        hash_connection(&mut h, key, base, token, user, name);
                    }
                }
            }
            h.finish()
        });
        self.revision.load(Ordering::Relaxed).wrapping_add(hash)
    }
    fn publish_refresh(&self, link: &Link, kind: Kind, c: &Connection, data: Catalog) {
        let mut data = Some(data);
        let mut encoded: Option<Vec<u8>> = None;
        let mut encoded_attempted = false;
        loop {
            let persist_needed = {
                let catalog = self.catalog.read().unwrap();
                if !connections(link, kind).contains(c) {
                    return;
                }
                let old = catalog.get(&c.key).filter(|d| d.connection.as_ref() == Some(c));
                needs_cache_write(old, data.as_ref().unwrap())
            };
            if persist_needed && !encoded_attempted {
                encoded = Self::encode_cache(data.as_ref().unwrap());
                encoded_attempted = true;
            }
            let mut catalog = self.catalog.write().unwrap();
            if !connections(link, kind).contains(c) {
                return;
            }
            let old = catalog.get(&c.key).filter(|d| d.connection.as_ref() == Some(c));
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
                    self.write_cache(kind, c, bytes);
                }
            }
            return;
        }
    }
    fn refresh_connection(&self, core: &Core, kind: Kind, adapter: Arc<dyn ServerAdapter>, c: Connection) {
        match adapter.refresh(core, &c) {
            Ok(mut data) => {
                data.connection = Some(c.clone());
                data.error = None;
                data.refreshed = Some(super::now_ms());
                self.publish_refresh(&core.link, kind, &c, data);
            }
            Err(error) => {
                let mut catalog = self.catalog.write().unwrap();
                if connections(&core.link, kind).contains(&c) {
                    self.record_error_locked(&mut catalog, &c, error);
                }
            }
        }
    }
    pub(super) fn refresh_kind(&self, core: &Core, kind: Kind) {
        let _refresh = self.refresh_lock.lock().unwrap();
        let Some(adapter) = self.adapter(kind) else { return };
        let keep: Vec<Connection> = self.all_connections(&core.link);
        self.catalog.write().unwrap().retain(|key, _| keep.iter().any(|c| &c.key == key));
        let conns = connections(&core.link, kind);
        for c in &conns {
            self.restore(kind, c);
        }
        for c in conns {
            self.refresh_connection(core, kind, adapter.clone(), c);
        }
    }
    fn refresh_with(&self, link: &Link, mut refresh_one: impl FnMut(Kind, Arc<dyn ServerAdapter>, Connection)) {
        let _refresh = self.refresh_lock.lock().unwrap();
        let keep: Vec<Connection> = self.all_connections(link);
        self.catalog.write().unwrap().retain(|key, _| keep.iter().any(|c| &c.key == key));
        let jobs: Vec<(Kind, Arc<dyn ServerAdapter>, Connection)> = self
            .adapters()
            .iter()
            .flat_map(|adapter| {
                let kind = adapter.kind();
                connections(link, kind).into_iter().map(move |c| (kind, adapter.clone(), c))
            })
            .collect();
        for (kind, _, c) in &jobs {
            self.restore(*kind, c);
        }
        for (kind, adapter, c) in jobs {
            refresh_one(kind, adapter, c);
        }
    }
    pub(super) fn refresh(&self, core: &Core) {
        self.refresh_with(&core.link, |kind, adapter, c| self.refresh_connection(core, kind, adapter, c));
    }
    /// The background round, every 30 seconds. Reading a library is the whole of it, 200 titles at a time, so that's done
    /// when a server was added or changed or didn't answer, else every five minutes, and never while something plays.
    pub(super) fn keep(&self, core: &Core, read: &mut Option<(Vec<Connection>, Instant)>) {
        self.keep_round(&core.link, read, || self.refresh(core));
    }
    fn keep_round(&self, link: &Link, read: &mut Option<(Vec<Connection>, Instant)>, refresh: impl FnOnce()) {
        let now = self.all_connections(link);
        if now.is_empty() {
            if read.as_ref().is_some_and(|(before, _)| !before.is_empty()) {
                self.catalog.write().unwrap().clear();
            }
            *read = Some((Vec::new(), Instant::now()));
            return;
        }
        let same = read.as_ref().is_some_and(|(before, _)| *before == now);
        let recent = read.as_ref().is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(300));
        if same && (recent || crate::skips::playback_wanted()) {
            return;
        }
        refresh();
        let failed = self.catalog.read().unwrap().values().any(|c| c.error.is_some());
        *read = (!failed).then(|| (now, Instant::now()));
    }

    /// Relay range requests without placing the server token in player URLs.
    pub(super) fn serve(&self, core: &Core, request: tiny_http::Request, id: &str) {
        let Some((request, adapter, c, item)) = self.resolve_or_404(&core.link, request, id) else {
            return;
        };
        let (url, _) = adapter.stream_url(core, &c, &item);
        let headers = adapter.headers(core, &c);
        static STREAM_AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let http = STREAM_AGENT.get_or_init(|| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(4))
                .timeout_read(Duration::from_secs(30))
                .build()
        });
        let mut upstream = http.request(request.method().as_str(), &url);
        for (name, value) in &headers {
            upstream = upstream.set(name, value);
        }
        upstream = upstream.set("Accept-Encoding", "identity");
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
            let _ = request.respond(tiny_http::Response::empty(if status == 404 { 404 } else { 502 }));
            return;
        }
        let length = response.header("Content-Length").and_then(|s| s.parse::<usize>().ok());
        let headers = ["Content-Type", "Content-Range", "Accept-Ranges"]
            .into_iter()
            .filter_map(|name| tiny_http::Header::from_bytes(name, response.header(name)?).ok())
            .collect();
        let reply = tiny_http::Response::new(tiny_http::StatusCode(status), headers, response.into_reader(), length, None);
        crate::library::on_its_own(request, move |request| {
            let _ = request.respond(reply);
        });
    }

    pub(super) fn image(&self, core: &Core, request: tiny_http::Request, id: &str, kind: &str, legacy: Option<&str>) {
        if !matches!(kind, "Primary" | "Backdrop") {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        }
        let Some((request, adapter, c, item)) = self.resolve_image(&core.link, request, id, legacy) else {
            return;
        };
        let url = adapter.image_url(&c, &format!("{item}/{kind}"));
        let headers = adapter.headers(core, &c);
        let mut req = agent().get(&url);
        for (name, value) in &headers {
            req = req.set(name, value);
        }
        let Ok(r) = req.call() else {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        };
        let content_type = r.header("Content-Type").unwrap_or("application/octet-stream").to_string();
        let length = r.header("Content-Length").and_then(|s| s.parse::<usize>().ok());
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
    fn resolve_image(&self, link: &Link, request: tiny_http::Request, id: &str, legacy: Option<&str>) -> Option<(tiny_http::Request, Arc<dyn ServerAdapter>, Connection, String)> {
        let found = self.resolve(link, id).or_else(|| {
            let legacy = legacy?;
            self.resolve(link, &format!("{legacy}{id}"))
        });
        let Some((_, adapter, c, item)) = found else {
            let _ = request.respond(tiny_http::Response::empty(404));
            return None;
        };
        Some((request, adapter, c, item))
    }
    /// Position writes are already ordered by Rune; each adapter keeps its server reports ordered too.
    pub(super) fn report(&self, core: &Core, id: &str, ms: i64, final_: bool) {
        let Some((_, adapter, c, item)) = self.resolve(&core.link, id) else {
            return;
        };
        adapter.report(core, &c, &item, ms, final_);
    }
}

impl Compat {
    /// Drop cached playback sessions and queued reports for a disconnected server key.
    fn forget_connection(&self, key: &str) {
        self.playback.lock().unwrap().retain(|_, p| p.connection.key != key);
        if let Some(queue) = self.reports.lock().unwrap().as_ref() {
            queue.entries.lock().unwrap().retain(|r| r.connection.key != key);
        }
    }
    /// Remove the stored connection and invalidate its cached sessions and queued reports.
    fn disconnect(&self, link: &Link, key: &str) -> Result<(), String> {
        link.remove_and_share("st", key, |_| {})?;
        self.forget_connection(key);
        Ok(())
    }

    pub(super) fn new(dialect: Dialect) -> Self {
        Self {
            dialect,
            pending: Mutex::new(None),
            playback: Mutex::new(HashMap::new()),
            reports: Mutex::new(None),
        }
    }
    pub(super) fn pending_code(&self) -> Option<String> {
        self.pending.lock().unwrap().as_ref().map(|p| p.code.clone())
    }
    fn auth(&self, core: &Core, conn: Option<&Connection>) -> String {
        (self.dialect.auth)(core, conn)
    }
    fn save(&self, core: &Core, base: &str, result: Value) -> Result<(), String> {
        let label = self.dialect.label;
        let token = result["AccessToken"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("{label} didn't return an access token."))?;
        let user = result["User"]["Id"]
            .as_str()
            .filter(|s| valid_user(s))
            .ok_or_else(|| format!("{label} didn't return a user ID."))?;
        let name = result["User"]["Name"].as_str().unwrap_or(label);
        let key = connections(&core.link, self.dialect.kind)
            .into_iter()
            .find(|c| c.base == base && c.user == user)
            .map(|c| c.key)
            .unwrap_or_else(|| format!("{}:{}", self.dialect.kind.setting(), jasktv_engine::random_hex(16)));
        core.link.put_record("st", &key, json!({"base":base, "token":token, "user":user, "name":name}))?;
        self.forget_connection(&key);
        *self.pending.lock().unwrap() = None;
        Ok(())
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
        let header = self.auth(core, Some(c));
        let reply = get_json(
            &self.dialect,
            &header,
            &c.base,
            &format!("/Items/{item}/PlaybackInfo?UserId={}", crate::search::enc(&c.user)),
            Some(&c.token),
        );
        let answered = reply.is_ok();
        let reply = reply.unwrap_or(Value::Null);
        let source = reply["MediaSources"].as_array().and_then(|sources| {
            sources.iter().find(|s| s["SupportsDirectPlay"] == true).or_else(|| sources.first())
        });
        let p = Playback {
            connection: c.clone(),
            source: source
                .and_then(|s| s["Id"].as_str())
                .filter(|s| valid_item(s))
                .unwrap_or(item)
                .to_string(),
            session: reply["PlaySessionId"].as_str().map(str::to_string),
            transcode: source.is_some_and(|s| {
                s["SupportsDirectPlay"] == false && s["SupportsDirectStream"] == false && s["SupportsTranscoding"] == true
            }),
            at: Instant::now(),
        };
        // Without an answer this is a guess: the next request asks again.
        if answered {
            self.playback.lock().unwrap().insert(full_id.to_string(), p.clone());
        }
        p
    }
    fn image_route(&self, c: &Connection, image_id: &str, kind: &str) -> String {
        let full = format!("{}{image_id}", prefix(self.dialect.kind, c));
        if self.dialect.kind == Kind::Jellyfin {
            format!("/img/jellyfin/{full}/{kind}")
        } else {
            format!("/img/servers/{}/{full}/{kind}", self.dialect.kind.origin())
        }
    }
}

impl ServerAdapter for Compat {
    fn kind(&self) -> Kind {
        self.dialect.kind
    }
    fn refresh(&self, core: &Core, c: &Connection) -> Result<Catalog, String> {
        let header = self.auth(core, Some(c));
        let fetch = |kind: &str| -> Result<Vec<Value>, String> {
            let mut items = Vec::new();
            loop {
                let path = format!(
                    "/Users/{}/Items?Recursive=true&IncludeItemTypes={kind}&Fields=ProviderIds,Overview,Genres,Path,MediaSources,DateCreated&EnableUserData=true&StartIndex={}&Limit=200",
                    crate::search::enc(&c.user),
                    items.len()
                );
                let page = get_json(&self.dialect, &header, &c.base, &path, Some(&c.token))?;
                let batch = page["Items"].as_array().ok_or_else(|| format!("Invalid {} catalogue.", self.dialect.label))?;
                let count = batch.len();
                items.extend(batch.iter().cloned());
                if count < 200 || items.len() >= 100_000 {
                    break;
                }
            }
            Ok(items)
        };
        let (shows, videos) = match fetch("Series").and_then(|shows| fetch("Movie,Episode,Video").map(|videos| (shows, videos))) {
            Ok(items) => items,
            Err(error) => return Err(error),
        };
        let by_id: HashMap<&str, &Value> = shows.iter().filter_map(|v| Some((v["Id"].as_str()?, v))).collect();
        let mut files = Vec::new();
        let mut positions = serde_json::Map::new();
        for v in videos {
            let Some(id) = v["Id"].as_str().filter(|s| valid_item(s)) else {
                continue;
            };
            let episode = v["Type"] == "Episode";
            let series = v["SeriesId"].as_str().and_then(|id| by_id.get(id)).copied();
            let source = series.unwrap_or(&v);
            let title = source["Name"].as_str().unwrap_or("Untitled").to_string();
            let tmdb = source["ProviderIds"]["Tmdb"].as_str().and_then(|s| s.parse::<i64>().ok());
            let filename = v["Path"].as_str().and_then(|p| p.rsplit(['/', '\\']).next()).unwrap_or("video.mp4");
            let mut f = MediaFile::default();
            f.id = format!("{}{id}", prefix(self.dialect.kind, c));
            f.path = filename.to_string();
            f.kind = if episode { "episode" } else { "movie" }.into();
            f.guess_title = title.clone();
            f.title = Some(title);
            f.tmdb = tmdb;
            f.year = source["ProductionYear"].as_i64().and_then(|y| i32::try_from(y).ok());
            f.season = v["ParentIndexNumber"].as_i64().and_then(|n| i32::try_from(n).ok());
            f.episode = v["IndexNumber"].as_i64().and_then(|n| i32::try_from(n).ok());
            f.ep_title = episode.then(|| v["Name"].as_str().unwrap_or("").to_string());
            f.ep_overview = if episode { v["Overview"].as_str().map(str::to_string) } else { None };
            f.added = date_ms(&v["DateCreated"]).unwrap_or(0);
            let duration = v["RunTimeTicks"].as_i64().unwrap_or(0) / 10_000;
            f.duration = (duration > 0).then_some(duration as f64 / 1000.0);
            let data = &v["UserData"];
            let position = data["PlaybackPositionTicks"].as_i64().unwrap_or(0) / 10_000;
            if let Some(t) = date_ms(&data["LastPlayedDate"]) {
                positions.insert(
                    format!("own:{}", f.id),
                    json!({
                        "p": if data["Played"] == true && position == 0 { duration } else { position },
                        "d": duration, "t": t
                    }),
                );
            }
            f.overview = source["Overview"].as_str().map(str::to_string);
            if let Some(image_id) = source["Id"].as_str().filter(|s| valid_item(s)) {
                if source["ImageTags"]["Primary"].is_string() {
                    f.poster = Some(self.image_route(c, image_id, "Primary"));
                }
                if source["BackdropImageTags"].as_array().is_some_and(|a| !a.is_empty()) {
                    f.backdrop = Some(self.image_route(c, image_id, "Backdrop"));
                }
            }
            if episode && v["ImageTags"]["Primary"].is_string() {
                f.still = Some(self.image_route(c, id, "Primary"));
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
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            files.push(f);
        }
        Ok(Catalog {
            connection: Some(c.clone()),
            files,
            positions,
            error: None,
            refreshed: Some(super::now_ms()),
        })
    }
    fn headers(&self, core: &Core, c: &Connection) -> Vec<(String, String)> {
        let header = self.auth(core, Some(c));
        if self.dialect.token_header == "Authorization" {
            vec![("Authorization".into(), format!("{header}, Token=\"{}\"", c.token))]
        } else {
            vec![
                ("Authorization".into(), header),
                (self.dialect.token_header.into(), c.token.clone()),
            ]
        }
    }
    fn stream_url(&self, core: &Core, c: &Connection, item: &str) -> (String, bool) {
        let full_id = format!("{}{item}", prefix(self.dialect.kind, c));
        let p = self.negotiate(core, c, item, &full_id);
        let base = format!("{}{}", c.base, self.dialect.api_base);
        let transcode = p.transcode;
        let url = if transcode {
            format!("{base}/Videos/{item}/stream.mp4?static=false&MediaSourceId={}&VideoCodec=h264&AudioCodec=aac", p.source)
        } else {
            format!("{base}/Videos/{item}/stream?static=true&MediaSourceId={}", p.source)
        };
        (url, transcode)
    }
    fn image_url(&self, c: &Connection, id: &str) -> String {
        let (item, kind) = id
            .rsplit_once('/')
            .filter(|(_, k)| matches!(*k, "Primary" | "Backdrop"))
            .map(|(i, k)| (i, k))
            .unwrap_or((id, "Primary"));
        format!("{}{}/Items/{item}/Images/{kind}", c.base, self.dialect.api_base)
    }
    fn report(&self, core: &Core, c: &Connection, item: &str, ms: i64, final_: bool) {
        let full_id = format!("{}{item}", prefix(self.dialect.kind, c));
        let playback = self
            .playback
            .lock()
            .unwrap()
            .get(&full_id)
            .filter(|p| p.connection == *c)
            .cloned();
        if final_ {
            self.playback.lock().unwrap().remove(&full_id);
        }
        let auth = self.auth(core, Some(c));
        let link = core.link.clone();
        let kind = self.dialect.kind;
        let mut sender = self.reports.lock().unwrap();
        let queue = sender.get_or_insert_with(|| {
            let queue = Arc::new(ReportQueue::default());
            let worker = queue.clone();
            let token_header = self.dialect.token_header;
            let api_base = self.dialect.api_base;
            let label = self.dialect.label;
            std::thread::spawn(move || {
                let mut active: Option<(Connection, String)> = None;
                loop {
                    let report = {
                        let mut entries = worker.entries.lock().unwrap();
                        while entries.is_empty() {
                            entries = worker.ready.wait(entries).unwrap();
                        }
                        entries.pop_front().unwrap()
                    };
                    let c = &report.connection;
                    if !connection_current(&link, kind, c) {
                        active = None;
                        continue;
                    }
                    let identity = (c.clone(), report.id.clone());
                    let mut payload = json!({"ItemId":report.id,"PositionTicks":report.ticks,"PlayMethod":"DirectPlay"});
                    if let Some(p) = &report.playback {
                        payload["MediaSourceId"] = json!(p.source);
                        payload["PlaySessionId"] = json!(p.session);
                        if p.transcode {
                            payload["PlayMethod"] = json!("Transcode");
                        }
                    }
                    let send = |path: &str| {
                        if !connection_current(&link, kind, c) {
                            return false;
                        }
                        let url = format!("{}{}{}", c.base, api_base, path);
                        let mut req = agent().post(&url);
                        if token_header == "Authorization" {
                            req = req.set("Authorization", &format!("{}, Token=\"{}\"", report.auth, c.token));
                        } else {
                            req = req.set("Authorization", &report.auth).set(token_header, &c.token);
                        }
                        req.send_json(payload.clone()).is_ok()
                    };
                    let started = active.as_ref() == Some(&identity) || send("/Sessions/Playing");
                    if started && connection_current(&link, kind, c) {
                        active = Some(identity);
                    }
                    let path = if report.final_ { "/Sessions/Playing/Stopped" } else { "/Sessions/Playing/Progress" };
                    let mut success = started && send(path);
                    if report.final_ {
                        for _ in 0..3 {
                            if success || !connection_current(&link, kind, c) {
                                break;
                            }
                            std::thread::sleep(Duration::from_secs(2));
                            if !connection_current(&link, kind, c) {
                                success = false;
                                break;
                            }
                            success = send(path);
                        }
                        active = None;
                    }
                    if !success && connection_current(&link, kind, c) {
                        eprintln!("{label} playback report failed");
                    }
                }
            });
            queue
        });
        let mut entries = queue.entries.lock().unwrap();
        let report = Report {
            playback,
            auth,
            connection: c.clone(),
            id: item.to_string(),
            ticks: ms.max(0).saturating_mul(10_000),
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
    fn action(&self, core: &Core, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        let header = self.auth(core, None);
        let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
        let label = self.dialect.label;
        let result: Result<Value, String> = (|| match action {
            "password" => {
                let base = address(v["address"].as_str().unwrap_or(""), label)?;
                let user = v["username"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| format!("Enter your {label} username."))?;
                let password = v["password"].as_str().unwrap_or("");
                let auth = post_json(&self.dialect, &header, &base, "/Users/AuthenticateByName", json!({"Username":user,"Pw":password}))?;
                self.save(core, &base, auth)?;
                Ok(json!({"refresh": true}))
            }
            "quick-start" => {
                if !self.dialect.quick_connect {
                    return Err(format!("{label} doesn't use Quick Connect."));
                }
                let base = address(v["address"].as_str().unwrap_or(""), label)?;
                let r = post_json(&self.dialect, &header, &base, "/QuickConnect/Initiate", json!({}))
                    .or_else(|_| get_json(&self.dialect, &header, &base, "/QuickConnect/Initiate", None))?;
                let secret = r["Secret"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("{label} didn't return a Quick Connect secret."))?;
                let code = r["Code"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("{label} didn't return a Quick Connect code."))?;
                *self.pending.lock().unwrap() = Some(Pending {
                    base: base.clone(),
                    secret: secret.to_string(),
                    code: code.to_string(),
                });
                let mut extra = json!({"refresh": false, "code": code});
                if self.dialect.activate {
                    let url = format!("{}{}/activate", base, self.dialect.api_base);
                    extra["activate"] = json!(url);
                    extra["instructions"] = json!(format!("Open {url} and enter the code."));
                }
                Ok(extra)
            }
            "quick-check" => {
                if !self.dialect.quick_connect {
                    return Err(format!("{label} doesn't use Quick Connect."));
                }
                let (base, secret) = {
                    let p = self.pending.lock().unwrap();
                    let p = p.as_ref().ok_or("Start Quick Connect first.")?;
                    (p.base.clone(), p.secret.clone())
                };
                let r = get_json(
                    &self.dialect,
                    &header,
                    &base,
                    &format!("/QuickConnect/Connect?secret={}", crate::search::enc(&secret)),
                    None,
                )?;
                let authenticated = r["Authenticated"] == true;
                if authenticated {
                    let auth = post_json(
                        &self.dialect,
                        &header,
                        &base,
                        "/Users/AuthenticateWithQuickConnect",
                        json!({"Secret":secret}),
                    )?;
                    self.save(core, &base, auth)?;
                }
                Ok(json!({"refresh": authenticated}))
            }
            "disconnect" => {
                let key = v["key"]
                    .as_str()
                    .ok_or_else(|| format!("Choose a {label} server to disconnect."))?;
                if !connections(&core.link, self.dialect.kind).iter().any(|c| c.key == key) {
                    return Err(format!("Unknown {label} server."));
                }
                self.disconnect(&core.link, key)?;
                Ok(json!({"refresh": false}))
            }
            "refresh" => Ok(json!({"refresh": true})),
            "quick-cancel" => {
                *self.pending.lock().unwrap() = None;
                Ok(json!({"refresh": false}))
            }
            _ => Err(format!("Unknown {label} action.")),
        })();
        match result {
            Ok(mut v) => {
                if let Some(obj) = v.as_object_mut() {
                    if !obj.contains_key("code") {
                        obj.insert("code".into(), json!(self.pending_code()));
                    }
                }
                (200, v)
            }
            // The client displays the server's diagnostic without exposing request headers or tokens.
            Err(e) => (200, json!({ "error": e })),
        }
    }
}

fn date_ms(value: &Value) -> Option<i64> {
    let date = time::OffsetDateTime::parse(value.as_str()?, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(date.unix_timestamp_nanos() / 1_000_000).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn empty_link(name: &str) -> (Arc<Link>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("jasktv-media-servers-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = Link::load(dir.join("state.json"), "", 7000, "full", vec![]);
        (link, dir)
    }
    fn add_connection(link: &Link, key: &str, base: &str, name: &str) {
        link.put_record("st", key, json!({"base": base, "token": "t", "user": "u", "name": name}))
            .unwrap();
    }
    struct Named(Kind);
    impl ServerAdapter for Named {
        fn kind(&self) -> Kind {
            self.0
        }
        fn refresh(&self, _core: &Core, _conn: &Connection) -> Result<Catalog, String> {
            unreachable!()
        }
        fn headers(&self, _core: &Core, _conn: &Connection) -> Vec<(String, String)> {
            Vec::new()
        }
        fn stream_url(&self, _core: &Core, _conn: &Connection, _item: &str) -> (String, bool) {
            unreachable!()
        }
        fn image_url(&self, _conn: &Connection, _id: &str) -> String {
            unreachable!()
        }
        fn report(&self, _core: &Core, _conn: &Connection, _id: &str, _ms: i64, _final_: bool) {
            unreachable!()
        }
        fn action(&self, _core: &Core, _action: &str, _body: Option<&[u8]>) -> (u16, Value) {
            unreachable!()
        }
    }
    fn all_servers(name: &str) -> (Servers, Arc<Link>, std::path::PathBuf) {
        let (link, dir) = empty_link(name);
        for kind in Kind::ALL {
            add_connection(&link, kind.setting(), &format!("http://{}-default.test", kind.origin()), kind.label());
            add_connection(&link, &format!("{}:key7", kind.setting()), &format!("http://{}-key.test", kind.origin()), kind.label());
        }
        let mut servers = Servers::new(dir.join("cache"));
        for kind in [Kind::Emby, Kind::Silo, Kind::Plex] {
            servers.register(Arc::new(Named(kind)));
        }
        (servers, link, dir)
    }

    #[test]
    fn prefix_and_resolve_return_exact_connection_for_every_kind() {
        let (servers, link, dir) = all_servers("resolve");
        for kind in Kind::ALL {
            let conns = connections(&link, kind);
            assert_eq!(conns.len(), 2);
            for c in &conns {
                let id = format!("{}{}", prefix(kind, c), "item123");
                let (got_kind, adapter, got, item) = servers.resolve(&link, &id).expect("resolves");
                assert_eq!(got_kind, kind);
                assert_eq!(adapter.kind(), kind);
                assert_eq!(got.key, c.key);
                assert_eq!(prefix(kind, &got), prefix(kind, c));
                assert_eq!(item, "item123");
            }
        }
        let keyed = connections(&link, Kind::Jellyfin).into_iter().find(|c| c.key.ends_with(":key7")).unwrap();
        assert_eq!(prefix(Kind::Jellyfin, &keyed), "jf-key7-");
        let id = format!("{}item123", prefix(Kind::Jellyfin, &keyed));
        let (kind, _, got, item) = servers.resolve(&link, &id).unwrap();
        assert_eq!((kind, got.key.as_str(), item.as_str()), (Kind::Jellyfin, keyed.key.as_str(), "item123"), "keyed connection beats legacy jf-");
        let legacy = connections(&link, Kind::Jellyfin).into_iter().find(|c| c.key == Kind::Jellyfin.setting()).unwrap();
        assert_eq!(prefix(Kind::Jellyfin, &legacy), "jf-");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kinds_never_collide_in_prefix_setting_or_origin() {
        let (servers, link, dir) = all_servers("collide");
        for (i, a) in Kind::ALL.iter().enumerate() {
            for b in &Kind::ALL[i + 1..] {
                assert_ne!(a.prefix(), b.prefix());
                assert_ne!(a.setting(), b.setting());
                assert_ne!(a.origin(), b.origin());
            }
            assert_eq!(Kind::parse(a.origin()), Some(*a));
            let c = connections(&link, *a).into_iter().find(|c| c.key == a.setting()).unwrap();
            let id = format!("{}same123", prefix(*a, &c));
            let (kind, _, got, item) = servers.resolve(&link, &id).expect("resolves");
            assert_eq!((kind, got.key.as_str(), item.as_str()), (*a, c.key.as_str(), "same123"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restoring_a_cache_reads_without_the_catalogue_lock_and_only_once() {
        let (link, dir) = empty_link("restore-lock");
        add_connection(&link, Kind::Jellyfin.setting(), "http://jellyfin.test", "Jellyfin");
        let servers = Servers::new(dir.join("cache"));
        let c = connections(&link, Kind::Jellyfin).into_iter().next().unwrap();
        let cat = Catalog {
            connection: Some(c.clone()),
            files: vec![MediaFile { id: format!("{}cached", prefix(Kind::Jellyfin, &c)), ..Default::default() }],
            ..Default::default()
        };
        let path = servers.cache_path(Kind::Jellyfin, &c);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, Servers::encode_cache(&cat).unwrap()).unwrap();
        let mut blocked = 0;
        servers.restore_with(Kind::Jellyfin, &c, |path| {
            if servers.catalog.try_write().is_err() {
                blocked += 1;
            }
            std::fs::File::open(path)
                .ok()
                .and_then(|file| serde_json::from_reader::<_, CachedCatalog>(file).ok())
        });
        assert_eq!(blocked, 0, "restore held the catalogue lock while reading its cache file");
        assert!(servers.catalog.read().unwrap().get(&c.key).is_some_and(|d| d.files.len() == 1));
        let mut reads = 0;
        servers.restore_with(Kind::Jellyfin, &c, |_| {
            reads += 1;
            None
        });
        assert_eq!(reads, 0, "an already-loaded catalogue was read from disk again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolving_an_id_copies_only_the_winning_connection() {
        let (servers, link, dir) = all_servers("resolve-copies");
        let id = format!("{}item123", Kind::Jellyfin.prefix());
        CONNECTION_CLONES.with(|c| c.set(0));
        let (kind, _, got, item) = servers.resolve(&link, &id).expect("resolves");
        assert_eq!((kind, got.key.as_str(), item.as_str()), (Kind::Jellyfin, Kind::Jellyfin.setting(), "item123"));
        assert_eq!(CONNECTION_CLONES.with(|c| c.get()), 0, "resolve copied every configured connection");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn contains_and_base_resolve_an_id_once() {
        let (servers, link, dir) = all_servers("resolve-once");
        let c = connections(&link, Kind::Jellyfin).into_iter().find(|c| c.key == Kind::Jellyfin.setting()).unwrap();
        let id = format!("{}listed", prefix(Kind::Jellyfin, &c));
        {
            let mut catalog = servers.catalog.write().unwrap();
            servers.install_catalog_locked(
                &mut catalog,
                &c,
                Catalog {
                    connection: Some(c.clone()),
                    files: vec![MediaFile { id: id.clone(), ..Default::default() }],
                    ..Default::default()
                },
            );
        }
        RESOLVES.with(|n| n.set(0));
        assert!(servers.contains_in(&link, &id));
        assert_eq!(RESOLVES.with(|n| n.get()), 1, "contains resolved the same id twice");
        RESOLVES.with(|n| n.set(0));
        assert_eq!(servers.base_in(&link, &id).as_deref(), Some(c.base.as_str()));
        assert_eq!(RESOLVES.with(|n| n.get()), 1, "base resolved the same id twice");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connections_scan_only_their_own_setting_keys() {
        let (link, dir) = empty_link("connections-range");
        let mut rows: Vec<(String, Value)> = Vec::new();
        for i in 0..300u32 {
            rows.push((format!("a-other-{i:04}"), json!({ "kept": true })));
        }
        rows.push((Kind::Jellyfin.setting().into(), json!({ "base": "http://jellyfin.test", "token": "t", "user": "u", "name": "Jellyfin" })));
        rows.push((format!("{}:key7", Kind::Plex.setting()), json!({ "base": "http://plex.test", "token": "t", "user": "u", "name": "Plex" })));
        for i in 0..300u32 {
            rows.push((format!("z-other-{i:04}"), json!({ "kept": true })));
        }
        link.put_many("st", rows, |_| {}).unwrap();
        SETTINGS_SCANNED.with(|c| c.set(0));
        assert_eq!(connections(&link, Kind::Jellyfin).len(), 1);
        assert_eq!(connections(&link, Kind::Emby).len(), 0);
        assert_eq!(connections(&link, Kind::Plex).len(), 1);
        let scanned = SETTINGS_SCANNED.with(|c| c.get());
        assert!(scanned > 0, "looking up connections did not walk the settings");
        assert!(scanned <= 6, "looking up connections visited {scanned} settings instead of stopping at the next key");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolving_an_id_scans_only_media_server_setting_keys() {
        let (servers, link, dir) = all_servers("resolve-range");
        let mut rows: Vec<(String, Value)> = Vec::new();
        for i in 0..300u32 {
            rows.push((format!("a-other-{i:04}"), json!({ "kept": true })));
            rows.push((format!("z-other-{i:04}"), json!({ "kept": true })));
        }
        link.put_many("st", rows, |_| {}).unwrap();
        let id = format!("{}item123", Kind::Jellyfin.prefix());
        SETTINGS_SCANNED.with(|c| c.set(0));
        let (kind, _, got, item) = servers.resolve(&link, &id).expect("resolves");
        assert_eq!((kind, got.key.as_str(), item.as_str()), (Kind::Jellyfin, Kind::Jellyfin.setting(), "item123"));
        let scanned = SETTINGS_SCANNED.with(|c| c.get());
        assert_eq!(scanned, 8, "resolving one id scanned {scanned} settings instead of the 8 media-server keys among 600");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_revision_or_resolve_snapshots_the_adapter_list_once() {
        let (servers, link, dir) = all_servers("adapter-snapshots");
        let mut rows: Vec<(String, Value)> = Vec::new();
        for i in 0..200u32 {
            rows.push((format!("a-other-{i:04}"), json!({ "kept": true })));
        }
        link.put_many("st", rows, |_| {}).unwrap();
        ADAPTER_SNAPSHOTS.with(|c| c.set(0));
        let _ = servers.revision_for(&link);
        assert_eq!(ADAPTER_SNAPSHOTS.with(|c| c.get()), 1, "revision snapshotted the adapter list once per setting key");
        ADAPTER_SNAPSHOTS.with(|c| c.set(0));
        let id = format!("{}item123", Kind::Jellyfin.prefix());
        assert!(servers.resolve(&link, &id).is_some());
        assert_eq!(ADAPTER_SNAPSHOTS.with(|c| c.get()), 1, "resolve snapshotted the adapter list twice");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn revision_hashes_every_connection_without_copying_any() {
        let (servers, link, dir) = all_servers("revision");
        CONNECTION_CLONES.with(|c| c.set(0));
        let before = servers.revision_for(&link);
        assert_eq!(CONNECTION_CLONES.with(|c| c.get()), 0, "revision copied a connection just to hash it");
        assert_eq!(servers.revision_for(&link), before);
        link.put_record("st", Kind::Jellyfin.setting(), json!({"base": "http://changed.test", "token": "t", "user": "u", "name": "Jellyfin"}))
            .unwrap();
        CONNECTION_CLONES.with(|c| c.set(0));
        assert_ne!(servers.revision_for(&link), before, "a connection edit still invalidates the revision");
        assert_eq!(CONNECTION_CLONES.with(|c| c.get()), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_revision_hashes_only_media_server_settings() {
        let (servers, link, dir) = all_servers("revision-range");
        let mut rows: Vec<(String, Value)> = Vec::new();
        for i in 0..400u32 {
            rows.push((format!("a-other-{i:04}"), json!({ "kept": true })));
            rows.push((format!("z-other-{i:04}"), json!({ "kept": true })));
        }
        link.put_many("st", rows, |_| {}).unwrap();
        SETTINGS_SCANNED.with(|c| c.set(0));
        let rev = servers.revision_for(&link);
        let scanned = SETTINGS_SCANNED.with(|c| c.get());
        assert_eq!(scanned, 8, "hashing a revision scanned {scanned} settings instead of the 8 media-server keys among 800");
        link.put_record("st", "a-other-0000", json!({ "kept": false })).unwrap();
        assert_eq!(servers.revision_for(&link), rev, "an unrelated setting does not move the revision");
        link.put_record("st", Kind::Plex.setting(), json!({ "base": "http://changed.test", "token": "t", "user": "u", "name": "Plex" }))
            .unwrap();
        assert_ne!(servers.revision_for(&link), rev, "a connection edit still invalidates the revision");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_restores_every_cache_before_reading_any_server() {
        let (link, dir) = empty_link("restore-order");
        add_connection(&link, Kind::Jellyfin.setting(), "http://jellyfin.test", "Jellyfin");
        add_connection(&link, Kind::Emby.setting(), "http://emby.test", "Emby");
        let mut servers = Servers::new(dir.join("cache"));
        servers.register(Arc::new(Named(Kind::Emby)));
        std::fs::create_dir_all(dir.join("cache")).unwrap();
        let mut keys = Vec::new();
        for kind in [Kind::Jellyfin, Kind::Emby] {
            let c = connections(&link, kind).into_iter().next().unwrap();
            let cat = Catalog {
                connection: Some(c.clone()),
                files: vec![MediaFile { id: format!("{}cached", prefix(kind, &c)), ..Default::default() }],
                positions: Default::default(),
                error: None,
                refreshed: Some(1),
            };
            std::fs::write(servers.cache_path(kind, &c), Servers::encode_cache(&cat).unwrap()).unwrap();
            keys.push(c.key);
        }
        let mut refreshed = 0;
        servers.refresh_with(&link, |_kind, _adapter, _c| {
            refreshed += 1;
            let catalog = servers.catalog.read().unwrap();
            for key in &keys {
                assert!(catalog.get(key).is_some_and(|d| d.files.len() == 1), "cache for {key} must be restored before any server is read");
            }
        });
        assert_eq!(refreshed, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_id_answers_404() {
        let (link, dir) = empty_link("unknown");
        add_connection(&link, Kind::Jellyfin.setting(), "http://jellyfin.test", "Jellyfin");
        let servers = Servers::new(dir.join("cache"));
        let c = connections(&link, Kind::Jellyfin).into_iter().next().unwrap();
        let listed = format!("{}listed", prefix(Kind::Jellyfin, &c));
        {
            let mut catalog = servers.catalog.write().unwrap();
            servers.install_catalog_locked(
                &mut catalog,
                &c,
                Catalog {
                    connection: Some(c.clone()),
                    files: vec![MediaFile { id: listed.clone(), ..Default::default() }],
                    positions: Default::default(),
                    error: None,
                    refreshed: Some(1),
                },
            );
        }
        let missing = format!("{}missing", prefix(Kind::Jellyfin, &c));
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let link2 = link.clone();
        let missing2 = missing.clone();
        let listed2 = listed.clone();
        let expected_key = c.key.clone();
        let worker = std::thread::spawn(move || {
            let request = server.recv().unwrap();
            assert!(servers.resolve_or_404(&link2, request, &missing2).is_none(), "unlisted id with right prefix must 404");
            let request = server.recv().unwrap();
            let (request, _adapter, got, item) = servers.resolve_or_404(&link2, request, &listed2).expect("listed id resolves");
            assert_eq!(got.key, expected_key);
            assert_eq!(item, "listed");
            let _ = request.respond(tiny_http::Response::empty(200));
        });
        use std::io::{BufRead, BufReader, Write};
        let ask = |id: &str| {
            let mut stream = std::net::TcpStream::connect(addr).unwrap();
            stream
                .write_all(format!("GET /api/direct?k=own:{id} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
                .unwrap();
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line).unwrap();
            line
        };
        assert!(ask(&missing).starts_with("HTTP/1.1 404"));
        assert!(ask(&listed).starts_with("HTTP/1.1 200"), "listed id should reach streaming");
        worker.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_connections_keep_does_no_http() {
        let (link, dir) = empty_link("keep");
        let mut servers = Servers::new(dir.join("cache"));
        let called = Arc::new(AtomicUsize::new(0));
        struct Probe(Arc<AtomicUsize>);
        impl ServerAdapter for Probe {
            fn kind(&self) -> Kind { Kind::Plex }
            fn refresh(&self, _core: &Core, _conn: &Connection) -> Result<Catalog, String> { self.0.fetch_add(1, Ordering::SeqCst); Ok(Catalog::default()) }
            fn headers(&self, _core: &Core, _conn: &Connection) -> Vec<(String, String)> { Vec::new() }
            fn stream_url(&self, _core: &Core, _conn: &Connection, _item: &str) -> (String, bool) { unreachable!() }
            fn image_url(&self, _conn: &Connection, _id: &str) -> String { unreachable!() }
            fn report(&self, _core: &Core, _conn: &Connection, _id: &str, _ms: i64, _final_: bool) { unreachable!() }
            fn action(&self, _core: &Core, _action: &str, _body: Option<&[u8]>) -> (u16, Value) { unreachable!() }
        }
        servers.register(Arc::new(Probe(called.clone())));
        let mut read = None;
        let mut rounds = 0;
        servers.keep_round(&link, &mut read, || rounds += 1);
        assert_eq!(called.load(Ordering::SeqCst), 0, "no server connection means no refresh");
        assert_eq!(rounds, 0);
        assert!(read.is_some_and(|(c, _)| c.is_empty()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_image_id_is_resolved_once_and_a_bare_id_still_finds_jellyfin() {
        let (link, dir) = empty_link("image-resolve");
        add_connection(&link, Kind::Jellyfin.setting(), "http://jellyfin.test", "Jellyfin");
        let servers = Servers::new(dir.join("cache"));
        let c = connections(&link, Kind::Jellyfin).into_iter().next().unwrap();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let link2 = link.clone();
        let prefixed = format!("{}item123", prefix(Kind::Jellyfin, &c));
        let worker = std::thread::spawn(move || {
            for (id, legacy, expect, resolves) in [
                (prefixed.as_str(), Some("jf-"), "item123", 1),
                ("item123", Some("jf-"), "item123", 2),
            ] {
                let request = server.recv().unwrap();
                CONNECTION_CLONES.with(|c| c.set(0));
                RESOLVES.with(|n| n.set(0));
                let (request, _adapter, got, item) = servers.resolve_image(&link2, request, id, legacy).expect("image id resolves");
                assert_eq!(got.key, "jellyfinConnection");
                assert_eq!(item, expect);
                assert_eq!(RESOLVES.with(|n| n.get()), resolves, "an image request resolved unnecessarily");
                assert_eq!(CONNECTION_CLONES.with(|c| c.get()), 0, "the image id copied a connection");
                let _ = request.respond(tiny_http::Response::empty(200));
            }
        });
        use std::io::{BufRead, BufReader, Write};
        for _ in 0..2 {
            let mut stream = std::net::TcpStream::connect(addr).unwrap();
            stream.write_all(b"GET /img/jellyfin/x/Primary HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line).unwrap();
            assert!(line.starts_with("HTTP/1.1 200"), "{line}");
        }
        worker.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disconnecting_a_jellyfin_compatible_server_clears_playback_sessions_and_queued_reports() {
        let (link, dir) = empty_link("compat-disconnect");
        add_connection(&link, Kind::Jellyfin.setting(), "http://jellyfin.test", "Jellyfin");
        let c = connections(&link, Kind::Jellyfin).into_iter().next().unwrap();
        let compat = Compat::new(Dialect::jellyfin());
        compat.playback.lock().unwrap().insert("jf-1".into(), Playback {
            connection: c.clone(), source: "src".into(), session: Some("sess".into()), transcode: false, at: Instant::now(),
        });
        let queue = Arc::new(ReportQueue::default());
        queue.entries.lock().unwrap().push_back(Report {
            playback: None, auth: "auth".into(), connection: c.clone(), id: "1".into(), ticks: 1, final_: false,
        });
        *compat.reports.lock().unwrap() = Some(queue.clone());
        compat.disconnect(&link, &c.key).unwrap();
        assert!(connections(&link, Kind::Jellyfin).is_empty());
        assert!(compat.playback.lock().unwrap().is_empty(), "cached playback sessions remain");
        assert!(queue.entries.lock().unwrap().is_empty(), "queued reports remain for the old connection");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
