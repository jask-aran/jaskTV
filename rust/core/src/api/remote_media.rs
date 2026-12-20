//! The embedded client gets media metadata from an account server and relays file ranges
//! through its own loopback API. Provider playback and the local catalogue stay independent.
use crate::{Core, media::MediaFile};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

struct Library {
    owner: String,
    base: String,
    secret: String,
    files: Vec<MediaFile>,
}

pub(super) struct RemoteMedia {
    library: RwLock<Option<Library>>,
    checked: Mutex<Option<Instant>>,
    restored: Mutex<Option<String>>,
    cache: PathBuf,
}

/// Cached metadata is account-encrypted, and its route is matched against the current account's
/// server records before use. The server access secret is never written into this cache.
#[derive(Serialize, Deserialize)]
struct CachedLibrary { base: String, route_tag: String, files: Vec<MediaFile> }

fn route_tag(secret: &str) -> String { format!("{:x}", Sha256::digest(secret.as_bytes())) }

#[derive(Deserialize)]
struct FileList {
    files: Vec<FileEntry>,
}

#[derive(Deserialize)]
struct FileEntry {
    #[serde(flatten)]
    file: MediaFile,
    filename: String,
}

impl RemoteMedia {
    pub(super) fn new(cache: PathBuf) -> Self {
        Self { library: RwLock::new(None), checked: Mutex::new(None), restored: Mutex::new(None), cache }
    }

    /// The saved Link already holds the account's server records at launch. Restore catalogue
    /// metadata locally, without waiting for a connection, only for a still-enrolled server.
    fn restore(&self, core: &Core) {
        let Some((owner, key)) = core.link.identity().filter(|_| core.link.in_app()) else {
            *self.library.write().unwrap() = None;
            *self.restored.lock().unwrap() = None;
            return;
        };
        let servers = core.link.servers();
        let mut restored = self.restored.lock().unwrap();
        {
            let mut library = self.library.write().unwrap();
            if library.as_ref().is_some_and(|l| l.owner != owner || !servers.iter().any(|(base, secret)| *base == l.base && *secret == l.secret)) {
                *library = None;
            }
            if library.is_some() { return; }
        }
        if servers.is_empty() || restored.as_deref() == Some(owner.as_str()) { return; }
        *restored = Some(owner.clone());
        let Some(cached) = std::fs::read(&self.cache).ok()
            .and_then(|bytes| jasktv_engine::crypto::open_bytes(&key, "remote-media", &owner, &bytes).ok())
            .and_then(|bytes| serde_json::from_slice::<CachedLibrary>(&bytes).ok()) else { return };
        let Some((base, secret)) = servers.into_iter().find(|(base, secret)| *base == cached.base && route_tag(secret) == cached.route_tag) else { return };
        *self.library.write().unwrap() = Some(Library { owner, base, secret, files: cached.files });
    }

    pub(super) fn refresh(&self, core: &Core) {
        if !core.link.in_app() { return; }
        self.restore(core);
        let Some((owner, account_key)) = core.link.identity() else { return };
        // Keep Home and other requests independent of this network I/O.
        let Ok(mut checked) = self.checked.try_lock() else { return };
        if checked.is_some_and(|at| at.elapsed() < Duration::from_secs(15)) { return; }
        let servers = core.link.servers();
        if servers.is_empty() {
            *self.library.write().unwrap() = None;
            *checked = None;
            return;
        }
        let agent = ureq::AgentBuilder::new().redirects(0)
            .timeout_connect(Duration::from_millis(1500))
            .timeout(Duration::from_secs(5)).build();
        let mut found = None;
        for (base, secret) in servers {
            if secret.is_empty() { continue; }
            let Ok(response) = agent.get(&format!("{base}/media"))
                .set("Authorization", &format!("Bearer {secret}")).call() else { continue };
            let Ok(list) = serde_json::from_reader::<_, FileList>(response.into_reader().take(64 << 20)) else { continue };
            let files: Vec<_> = list.files.into_iter().map(|entry| {
                let mut file = entry.file;
                // /media intentionally provides a filename, without the server's filesystem path.
                file.path = entry.filename;
                file
            }).collect();
            let populated = !files.is_empty();
            found = Some(Library { owner: owner.clone(), base, secret, files });
            if populated { break; }
        }
        // A transient network failure is not an empty catalogue. Keep the valid snapshot until
        // a successful refresh (including an explicitly empty result) replaces it.
        if let Some(found) = found.filter(|_| core.link.identity().is_some_and(|(id, _)| id == owner)) {
            let cache = CachedLibrary { base: found.base.clone(), route_tag: route_tag(&found.secret), files: found.files.clone() };
            if let Ok(encoded) = serde_json::to_vec(&cache) {
                let bytes = jasktv_engine::crypto::seal_bytes(&account_key, "remote-media", &owner, &encoded);
                let tmp = self.cache.with_extension("tmp");
                if std::fs::write(&tmp, bytes).is_ok() { let _ = std::fs::rename(tmp, &self.cache); }
            }
            *self.library.write().unwrap() = Some(found);
        }
        *checked = Some(Instant::now());
    }

    pub(super) fn files(&self, core: &Core) -> Vec<MediaFile> {
        self.restore(core);
        self.library.read().unwrap().as_ref().map(|l| l.files.clone()).unwrap_or_default()
    }

    pub(super) fn contains(&self, core: &Core, id: &str) -> bool {
        self.restore(core);
        self.library.read().unwrap().as_ref().is_some_and(|l| l.files.iter().any(|f| f.id == id))
    }

    /// Forward one media request with its Range and length. Streaming stays on the request's
    /// worker, without buffering the file or exposing the account server's access secret.
    pub(super) fn serve(&self, core: &Core, request: tiny_http::Request, id: &str) {
        self.restore(core);
        let route = self.library.read().unwrap().as_ref().and_then(|l| {
            l.files.iter().find(|f| f.id == id).map(|f| {
                let name = crate::search::enc(&f.path).replace('+', "%20");
                (format!("{}/media/{}/{name}", l.base, crate::search::enc(id)), l.secret.clone())
            })
        });
        let Some((url, secret)) = route else {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        };
        let agent = ureq::AgentBuilder::new().redirects(0)
            .timeout_connect(Duration::from_secs(4)).timeout_read(Duration::from_secs(30)).build();
        let mut outgoing = agent.request(request.method().as_str(), &url)
            .set("Authorization", &format!("Bearer {secret}"))
            .set("Accept-Encoding", "identity");
        for name in ["Range", "If-Range"] {
            if let Some(header) = request.headers().iter().find(|h| h.field.equiv(name)) {
                outgoing = outgoing.set(name, header.value.as_str());
            }
        }
        let upstream = match outgoing.call() {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(_) => {
                let _ = request.respond(tiny_http::Response::empty(502));
                return;
            }
        };
        let status = upstream.status();
        if !matches!(status, 200 | 206 | 416) {
            let _ = request.respond(tiny_http::Response::empty(if status == 404 { 404 } else { 502 }));
            return;
        }
        let length = upstream.header("Content-Length").and_then(|v| v.parse::<usize>().ok());
        let headers = ["Content-Type", "Content-Range", "Accept-Ranges"].into_iter()
            .filter_map(|name| tiny_http::Header::from_bytes(name, upstream.header(name)?).ok()).collect();
        let reply = tiny_http::Response::new(tiny_http::StatusCode(status), headers, upstream.into_reader(), length, None);
        let _ = request.respond(reply);
    }
}
