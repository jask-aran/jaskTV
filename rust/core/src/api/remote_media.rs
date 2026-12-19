//! The embedded client gets media metadata from an account server and relays file ranges
//! through its own loopback API. Provider playback and the local catalogue stay independent.
use crate::{Core, media::MediaFile};
use serde::Deserialize;
use std::io::Read;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

struct Library {
    base: String,
    secret: String,
    files: Vec<MediaFile>,
}

#[derive(Default)]
pub(super) struct RemoteMedia {
    library: RwLock<Option<Library>>,
    checked: Mutex<Option<Instant>>,
}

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
    pub(super) fn refresh(&self, core: &Core) {
        if !core.link.in_app() { return; }
        // Keep Home and other requests independent of this network I/O.
        let mut checked = self.checked.lock().unwrap();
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
            found = Some(Library { base, secret, files });
            if populated { break; }
        }
        *self.library.write().unwrap() = found;
        *checked = Some(Instant::now());
    }

    pub(super) fn files(&self) -> Vec<MediaFile> {
        self.library.read().unwrap().as_ref().map(|l| l.files.clone()).unwrap_or_default()
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.library.read().unwrap().as_ref().is_some_and(|l| l.files.iter().any(|f| f.id == id))
    }

    /// Forward one media request with its Range and length. Streaming stays on the request's
    /// worker, without buffering the file or exposing the account server's access secret.
    pub(super) fn serve(&self, request: tiny_http::Request, id: &str) {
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
