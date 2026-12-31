//! The embedded client gets media metadata from an account server and relays file ranges
//! through its own loopback API. Provider playback and the local catalogue stay independent.
use super::{owned_files_changed, same_media_files};
use crate::{media::MediaFile, Core};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

struct Library {
    owner: String,
    base: String,
    secret: String,
    files: Vec<MediaFile>,
    /// The server's `ETag` for this list, once it was read from there (not from the cache on disk).
    tag: Option<String>,
}

pub(super) struct RemoteMedia {
    library: RwLock<Option<Library>>,
    checked: Mutex<Option<Instant>>,
    restored: Mutex<Option<String>>,
    cache: PathBuf,
    /// Bumped only when the library's files change (see replace_locked/revision()).
    revision: AtomicU64,
}

/// Cached metadata is account-encrypted, and its route is matched against the current account's
/// server records before use. The server access secret is never written into this cache.
#[derive(Serialize, Deserialize)]
struct CachedLibrary {
    base: String,
    route_tag: String,
    files: Vec<MediaFile>,
}

fn route_tag(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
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
    pub(super) fn new(cache: PathBuf) -> Self {
        Self {
            library: RwLock::new(None),
            checked: Mutex::new(None),
            restored: Mutex::new(None),
            cache,
            revision: AtomicU64::new(0),
        }
    }

    /// The saved Link already holds the account's server records at launch. Restore catalogue
    /// metadata locally, without waiting for a connection, only for a still-enrolled server.
    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// Replace the held library (if any) and advance the derived-snapshot revision only when the
    /// files owned cards depend on actually change. Route/base/secret updates with identical files
    /// still replace the Library for serving, without forcing a card rebuild.
    fn replace_locked(&self, slot: &mut Option<Library>, next: Option<Library>) {
        let changed = owned_files_changed(
            slot.as_ref().map(|l| l.files.as_slice()),
            next.as_ref().map_or(&[], |l| l.files.as_slice()),
        );
        *slot = next;
        if changed {
            self.bump();
        }
    }

    /// Library revision for derived-snapshot caching (restore runs first, as files() does).
    pub(super) fn revision(&self, core: &Core) -> u64 {
        self.restore(core);
        self.revision.load(Ordering::Relaxed)
    }

    fn restore(&self, core: &Core) {
        let Some((owner, key)) = core.link.identity().filter(|_| core.link.in_app()) else {
            let mut library = self.library.write().unwrap();
            self.replace_locked(&mut library, None);
            drop(library);
            *self.restored.lock().unwrap() = None;
            return;
        };
        let servers = core.link.servers();
        let mut restored = self.restored.lock().unwrap();
        // Invalid routes stop serving immediately; keep the old files aside so replacing them from
        // the cache with identical files does not advance the revision unnecessarily.
        let old = {
            let mut library = self.library.write().unwrap();
            let invalid = library.as_ref().is_some_and(|l| {
                l.owner != owner
                    || !servers
                        .iter()
                        .any(|(base, secret)| *base == l.base && *secret == l.secret)
            });
            if invalid {
                library.take()
            } else {
                if library.is_some() {
                    return;
                }
                None
            }
        };
        if servers.is_empty() || restored.as_deref() == Some(owner.as_str()) {
            if old.as_ref().is_some_and(|l| !l.files.is_empty()) {
                self.bump();
            }
            return;
        }
        *restored = Some(owner.clone());
        let next = std::fs::read(&self.cache)
            .ok()
            .and_then(|bytes| {
                jasktv_engine::crypto::open_bytes(&key, "remote-media", &owner, &bytes).ok()
            })
            .and_then(|bytes| serde_json::from_slice::<CachedLibrary>(&bytes).ok())
            .and_then(|cached| {
                let (base, secret) = servers.into_iter().find(|(base, secret)| {
                    *base == cached.base && route_tag(secret) == cached.route_tag
                })?;
                Some(Library {
                    owner,
                    base,
                    secret,
                    files: cached.files,
                    tag: None,
                })
            });
        let changed = owned_files_changed(
            old.as_ref().map(|l| l.files.as_slice()),
            next.as_ref().map_or(&[], |l| l.files.as_slice()),
        );
        *self.library.write().unwrap() = next;
        if changed {
            self.bump();
        }
    }

    pub(super) fn refresh(&self, core: &Core) {
        if !core.link.in_app() {
            return;
        }
        self.restore(core);
        let Some((owner, account_key)) = core.link.identity() else {
            return;
        };
        // Keep Home and other requests independent of this network I/O.
        let Ok(mut checked) = self.checked.try_lock() else {
            return;
        };
        if checked.is_some_and(|at| at.elapsed() < Duration::from_secs(15)) {
            return;
        }
        let servers = core.link.servers();
        if servers.is_empty() {
            let mut library = self.library.write().unwrap();
            self.replace_locked(&mut library, None);
            drop(library);
            *checked = None;
            return;
        }
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_millis(1500))
            .timeout(Duration::from_secs(5))
            .build();
        let mut found = None;
        for (base, secret) in servers {
            if secret.is_empty() {
                continue;
            }
            let held = self.library.read().unwrap().as_ref().and_then(|l| {
                (l.owner == owner && l.base == base && l.secret == secret).then(|| l.tag.clone())?
            });
            let mut ask = agent
                .get(&format!("{base}/media"))
                .set("Authorization", &format!("Bearer {secret}"))
                .set("Accept-Encoding", "gzip");
            if let Some(tag) = &held {
                ask = ask.set("If-None-Match", tag);
            }
            let Ok(response) = ask.call() else {
                continue;
            };
            if response.status() == 304 {
                // The list held is still the server's: nothing to read, compare or write.
                *checked = Some(Instant::now());
                return;
            }
            let tag = response.header("ETag").map(str::to_string);
            let Ok(list) =
                serde_json::from_reader::<_, FileList>(std::io::BufReader::new(
                    crate::list_body(response).take(64 << 20),
                ))
            else {
                continue;
            };
            let files: Vec<_> = list
                .files
                .into_iter()
                .map(|entry| {
                    let mut file = entry.file;
                    // /media intentionally provides a filename, without the server's filesystem path.
                    file.path = entry.filename;
                    file
                })
                .collect();
            let populated = !files.is_empty();
            found = Some(Library {
                owner: owner.clone(),
                base,
                secret,
                files,
                tag,
            });
            if populated {
                break;
            }
        }
        // A transient network failure is not an empty catalogue. Keep the valid snapshot until
        // a successful refresh (including an explicitly empty result) replaces it.
        if let Some(found) =
            found.filter(|_| core.link.identity().is_some_and(|(id, _)| id == owner))
        {
            // Skip the seal+rewrite when the held library and its on-disk cache already
            // are this exact route and files: this refresh runs every few seconds on
            // an embedded client, and re-sealing + rewriting flash each time buys
            // nothing. A changed route or file list still rewrites below.
            let unchanged = {
                let held = self.library.read().unwrap();
                held.as_ref().is_some_and(|l| {
                    l.owner == found.owner
                        && l.base == found.base
                        && l.secret == found.secret
                        && same_media_files(&l.files, &found.files)
                })
            };
            if !unchanged || !self.cache.is_file() {
                let cache = CachedLibrary {
                    base: found.base.clone(),
                    route_tag: route_tag(&found.secret),
                    files: found.files.clone(),
                };
                if let Ok(encoded) = serde_json::to_vec(&cache) {
                    let bytes = jasktv_engine::crypto::seal_bytes(
                        &account_key,
                        "remote-media",
                        &owner,
                        &encoded,
                    );
                    let tmp = self.cache.with_extension("tmp");
                    if std::fs::write(&tmp, bytes).is_ok() {
                        let _ = std::fs::rename(tmp, &self.cache);
                    }
                }
            }
            let mut library = self.library.write().unwrap();
            self.replace_locked(&mut library, Some(found));
        }
        *checked = Some(Instant::now());
    }

    pub(super) fn files(&self, core: &Core) -> Vec<MediaFile> {
        self.restore(core);
        self.library
            .read()
            .unwrap()
            .as_ref()
            .map(|l| l.files.clone())
            .unwrap_or_default()
    }

    /// Keep the files and the route they came from together even if a refresh changes servers.
    pub(super) fn measured(&self) -> Option<(u64, std::collections::HashSet<String>)> {
        let held = self.library.read().unwrap();
        let library = held.as_ref()?;
        let bps = crate::away::bps_at(&library.base)?;
        Some((bps, library.files.iter().map(|f| f.id.clone()).collect()))
    }

    #[cfg(test)]
    pub(super) fn install_for_test(&self, core: &Core, files: Vec<MediaFile>) {
        let (owner, _) = core.link.identity().unwrap();
        let (base, secret) = core.link.servers().into_iter().next().unwrap();
        self.replace_locked(&mut self.library.write().unwrap(), Some(Library { owner, base, secret, files, tag: None }));
    }

    /// Where the library's server is.
    pub(super) fn base(&self) -> Option<String> { self.library.read().unwrap().as_ref().map(|l| l.base.clone()) }

    pub(super) fn contains(&self, core: &Core, id: &str) -> bool {
        self.restore(core);
        self.library
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|l| l.files.iter().any(|f| f.id == id))
    }

    /// Where a file is on its server, and the secret to ask with.
    fn route(&self, core: &Core, id: &str) -> Option<(String, String)> {
        self.restore(core);
        self.library.read().unwrap().as_ref().and_then(|l| {
            l.files.iter().find(|f| f.id == id).map(|f| {
                let name = crate::search::enc(&f.path).replace('+', "%20");
                (
                    format!("{}/media/{}/{name}", l.base, crate::search::enc(id)),
                    l.secret.clone(),
                )
            })
        })
    }

    /// A file's size, and its first and last `n` bytes.
    pub(super) fn ends(&self, core: &Core, id: &str, n: u64) -> Option<super::subtitles::Ends> {
        let (url, secret) = self.route(core, id)?;
        let part = |from: u64, to: u64| {
            let reply = ureq::get(&url)
                .timeout(Duration::from_secs(4))
                .set("Authorization", &format!("Bearer {secret}"))
                .set("Accept-Encoding", "identity")
                .set("Range", &format!("bytes={from}-{to}"))
                .call()
                .ok()
                .filter(|r| r.status() == 206)?;
            let size = reply.header("Content-Range")?.rsplit('/').next()?.parse::<u64>().ok()?;
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(reply.into_reader(), n), &mut bytes).ok()?;
            Some((size, bytes))
        };
        let (size, head) = part(0, n - 1)?;
        let (_, tail) = part(size.checked_sub(n)?, size - 1)?;
        Some((size, head, tail))
    }

    /// Forward one media request with its Range and length. It streams from its own thread, without
    /// buffering the file or exposing the account server's access secret.
    pub(super) fn serve(&self, core: &Core, request: tiny_http::Request, id: &str) {
        let route = self.route(core, id);
        let Some((url, secret)) = route else {
            let _ = request.respond(tiny_http::Response::empty(404));
            return;
        };
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let agent = AGENT.get_or_init(|| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(4))
                .timeout_read(Duration::from_secs(30))
                .build()
        });
        let mut outgoing = agent
            .request(request.method().as_str(), &url)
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
            let _ = request.respond(tiny_http::Response::empty(if status == 404 {
                404
            } else {
                502
            }));
            return;
        }
        let length = upstream
            .header("Content-Length")
            .and_then(|v| v.parse::<usize>().ok());
        let headers = ["Content-Type", "Content-Range", "Accept-Ranges"]
            .into_iter()
            .filter_map(|name| tiny_http::Header::from_bytes(name, upstream.header(name)?).ok())
            .collect();
        let reply = tiny_http::Response::new(
            tiny_http::StatusCode(status),
            headers,
            upstream.into_reader(),
            length,
            None,
        );
        crate::library::on_its_own(request, move |request| {
            let _ = request.respond(reply);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: &str, title: &str) -> MediaFile {
        MediaFile {
            id: id.into(),
            path: format!("{title}.mkv"),
            title: Some(title.into()),
            ..Default::default()
        }
    }

    fn library(base: &str, secret: &str, files: Vec<MediaFile>) -> Library {
        Library {
            owner: "owner".into(),
            base: base.into(),
            secret: secret.into(),
            files,
            tag: None,
        }
    }

    #[test]
    fn revision_only_tracks_visible_file_changes() {
        let media = RemoteMedia::new(PathBuf::from("unused-remote-media-cache"));
        let rev = || media.revision.load(Ordering::Relaxed);
        let install = |next| {
            let mut slot = media.library.write().unwrap();
            media.replace_locked(&mut slot, next);
        };
        assert_eq!(rev(), 0);
        install(Some(library("http://a", "s1", vec![file("1", "Alpha")])));
        assert_eq!(rev(), 1);
        // Identical refresh in a fresh Library object: no revision bump.
        install(Some(library("http://a", "s1", vec![file("1", "Alpha")])));
        assert_eq!(rev(), 1);
        // Base/secret change replacing the Library route with identical files: still no bump.
        install(Some(library("http://b", "s2", vec![file("1", "Alpha")])));
        assert_eq!(rev(), 1);
        assert_eq!(
            media.library.read().unwrap().as_ref().unwrap().base,
            "http://b"
        );
        // Changed file content bumps.
        install(Some(library("http://b", "s2", vec![file("1", "Beta")])));
        assert_eq!(rev(), 2);
        let mut changed = file("1", "Beta");
        changed.size = 42;
        install(Some(library("http://b", "s2", vec![changed])));
        assert_eq!(rev(), 3);
        // Clearing non-empty files bumps; empty -> none and none -> empty do not.
        install(None);
        assert_eq!(rev(), 4);
        install(Some(library("http://b", "s2", vec![])));
        assert_eq!(rev(), 4);
        install(None);
        assert_eq!(rev(), 4);
    }
}
