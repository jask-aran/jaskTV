//! Jellyfin server discovery on the local network.
//!
//! The server protocol itself is the shared Jellyfin/Emby/Silo implementation in `media_servers.rs`;
//! `Jellyfin` keeps the old wrapper methods and status/action shapes core and existing clients use.

use super::media_servers::{Catalog, Compat, Connection, Dialect, Kind, Servers};
use crate::media::MediaFile;
use crate::messages;
use crate::Core;
use serde_json::{json, Value};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Jellyfin's discovery protocol broadcasts a question to UDP 7359. Discovery is only a hint:
/// the user must still authenticate with the server they select.
pub(super) fn discover() -> (u16, Value) {
    let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
        Ok(socket) => socket,
        Err(_) => return (500, messages::value(messages::JELLYFIN_START_FAILED, "Couldn't start Jellyfin discovery.")),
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
            messages::value(messages::JELLYFIN_SEARCH_FAILED, "Couldn't search for Jellyfin servers."),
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

pub(super) struct Jellyfin {
    servers: Servers,
    adapter: Arc<Compat>,
}
impl Jellyfin {
    pub(super) fn new(cache_dir: std::path::PathBuf) -> Self {
        let adapter = Arc::new(Compat::new(Dialect::jellyfin()));
        let servers = Servers::with_adapter(cache_dir, adapter.clone());
        Self { servers, adapter }
    }
    pub(super) fn status(&self, core: &Core) -> Value {
        let mut v = self.servers.status_kind(core, Kind::Jellyfin);
        if let Some(obj) = v.as_object_mut() {
            obj.insert("code".into(), json!(self.adapter.pending_code()));
        }
        v
    }
    pub(super) fn action(&self, core: &Core, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        self.servers.action(core, Kind::Jellyfin, action, body)
    }
    pub(super) fn files(&self, core: &Core) -> Vec<MediaFile> {
        self.servers.files(core)
    }
    pub(super) fn positions(&self, core: &Core) -> serde_json::Map<String, Value> {
        self.servers.positions(core)
    }
    pub(super) fn contains(&self, core: &Core, id: &str) -> bool {
        self.servers.contains(core, id)
    }
    pub(super) fn base(&self, core: &Core, id: &str) -> Option<String> {
        self.servers.base(core, id)
    }
    pub(super) fn keep(&self, core: &Core, read: &mut Option<(Vec<Connection>, Instant)>) {
        self.servers.keep(core, read)
    }
    pub(super) fn serve(&self, core: &Core, request: tiny_http::Request, id: &str) {
        self.servers.serve(core, request, id)
    }
    pub(super) fn image(&self, core: &Core, request: tiny_http::Request, id: &str, kind: &str) {
        self.servers.image(core, request, id, kind, Some(Kind::Jellyfin.prefix()));
    }
    pub(super) fn report(&self, core: &Core, id: &str, milliseconds: i64, final_: bool) {
        self.servers.report(core, id, milliseconds, final_)
    }
    pub(super) fn revision(&self, core: &Core) -> u64 {
        self.servers.revision(core)
    }
    #[cfg(test)]
    fn encode_cache(data: &Catalog) -> Option<Vec<u8>> {
        Servers::encode_cache(data)
    }
}
impl std::ops::Deref for Jellyfin {
    type Target = Servers;
    fn deref(&self) -> &Servers {
        &self.servers
    }
}

#[cfg(test)]
use super::media_servers::{connection_revision, needs_cache_write, CachedCatalog};
#[cfg(test)]
use std::sync::atomic::Ordering;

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
