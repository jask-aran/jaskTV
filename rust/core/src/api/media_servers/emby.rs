//! Emby: Jellyfin-compatible routes under `/emby`, with Emby's Authorization header and `X-Emby-Token`.

use super::{Compat, Connection, Dialect, Kind, ServerAdapter};
use crate::Core;
use std::sync::Arc;

/// Emby's auth header: `Emby UserId="...", Client="...", Device="...", DeviceId="...", Version="..."`.
/// UserId is only present once a user is signed in (docs: dev.emby.media/doc/restapi/User-Authentication.html).
fn authorization(tag: &str, user: Option<&str>) -> String {
    let user = user.map(|u| format!("UserId=\"{u}\", ")).unwrap_or_default();
    format!("Emby {user}Client=\"jaskTV\", Device=\"jaskTV\", DeviceId=\"jasktv-{tag}\", Version=\"1.0\"")
}

fn auth(core: &Core, conn: Option<&Connection>) -> String {
    authorization(&core.link.installation_tag(), conn.map(|c| c.user.as_str()))
}

fn dialect() -> Dialect {
    Dialect {
        kind: Kind::Emby,
        label: "Emby",
        api_base: "/emby",
        auth,
        token_header: "X-Emby-Token",
        // The fetched Emby docs don't describe Quick Connect; sign in with the username and password.
        quick_connect: false,
        activate: false,
    }
}

pub(super) fn adapter() -> Arc<dyn ServerAdapter> {
    Arc::new(Compat::new(dialect()))
}

#[cfg(test)]
pub(super) fn test_core(tag: &str) -> (Arc<crate::link::Link>, crate::Core, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("jasktv-media-server-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", Vec::new());
    let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
    let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
    let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("cache"));
    let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
    let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
    let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
    let images = Arc::new(crate::images::Images::new(dir.join("images"), 0));
    let meta = Arc::new(crate::meta::Meta::new(dir.join("meta")));
    let anime = crate::anime::Anime::nobody(&dir.join("anime"));
    let api = crate::api::Api::new(dir.join("api"));
    let cfg = crate::Config {
        listen: String::new(),
        account_server: String::new(),
        prowlarr_url: String::new(),
        prowlarr_key: String::new(),
        torrserver_url: String::new(),
        torrserver_public_url: String::new(),
        max_results: 1,
        services: Vec::new(),
        torrent_cache_gb: 0.0,
        image_cache_gb: 0.0,
        role: "full".into(),
        advertise: Vec::new(),
        public_url: String::new(),
        library_dir: String::new(),
    };
    let search = crate::search::Search::new(cfg, services.clone());
    let core = crate::Core {
        account_panel: String::new(),
        listen: String::new(),
        tickets: Default::default(),
        hosts: Vec::new(),
        shared,
        guides,
        status_now: std::sync::atomic::AtomicBool::new(false),
        search,
        link: link.clone(),
        provider,
        matcher,
        services,
        lan,
        tv: Default::default(),
        images,
        meta,
        anime,
        library: None,
        media: None,
        api,
    };
    (link, core, dir)
}

#[cfg(test)]
pub(super) fn test_movie(id: &str, title: &str) -> serde_json::Value {
    serde_json::json!({
        "Id": id,
        "Type": "Movie",
        "Name": title,
        "ProductionYear": 2024,
        "DateCreated": "2026-01-02T03:04:05Z",
        "RunTimeTicks": 600_000_000,
        "ProviderIds": {"Tmdb": "123"},
        "Path": format!("/films/{title}.mkv"),
        "MediaSources": [{"Size": 1234, "MediaStreams": [{"Type": "Video", "Width": 1920, "Height": 1080}]}],
        "UserData": {"PlaybackPositionTicks": 300_000_000, "LastPlayedDate": "2026-01-02T04:00:00Z", "Played": false},
        "CommunityRating": 7.5,
        "Genres": ["Drama"],
        "ImageTags": {"Primary": "primary-tag"},
        "BackdropImageTags": ["backdrop-tag"]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{connections, prefix};
    use serde_json::{json, Value};
    use std::io::Read;
    use std::sync::Mutex;

    #[derive(Clone)]
    #[derive(Debug)]
    struct Seen {
        method: String,
        url: String,
        auth: Option<String>,
        token: Option<String>,
        body: String,
    }

    #[test]
    fn emby_signs_in_and_reads_through_its_emby_base_with_both_headers() {
        let (link, core, dir) = test_core("emby-headers");
        let adapter = adapter();
        assert_eq!(adapter.kind(), Kind::Emby);

        let seen = Arc::new(Mutex::new(Vec::<Seen>::new()));
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let recorder = seen.clone();
        std::thread::spawn(move || {
            for mut r in server.incoming_requests() {
                let method = r.method().as_str().to_string();
                let url = r.url().to_string();
                let auth = r.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.as_str().to_string());
                let token = r.headers().iter().find(|h| h.field.equiv("X-Emby-Token")).map(|h| h.value.as_str().to_string());
                let mut body = String::new();
                let _ = r.as_reader().read_to_string(&mut body);
                recorder.lock().unwrap().push(Seen { method: method.clone(), url: url.clone(), auth, token, body });
                let head = || tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap();
                let path = url.split('?').next().unwrap_or("");
                let response = if method == "POST" && path == "/emby/Users/AuthenticateByName" {
                    tiny_http::Response::from_string(
                        json!({"AccessToken": "tok-1", "User": {"Id": "user1", "Name": "Alex"}}).to_string(),
                    )
                    .with_header(head())
                } else if method == "GET" && path == "/emby/Users/user1/Items" {
                    let items = if url.contains("IncludeItemTypes=Series") { json!([]) } else { json!([test_movie("item1", "Film")]) };
                    tiny_http::Response::from_string(json!({"Items": items}).to_string()).with_header(head())
                } else {
                    tiny_http::Response::from_string("{}").with_status_code(404)
                };
                let _ = r.respond(response);
            }
        });

        let ask = json!({"address": base, "username": "alex", "password": "pw"}).to_string();
        let (code, reply) = adapter.action(&core, "password", Some(ask.as_bytes()));
        assert_eq!(code, 200);
        assert!(reply["error"].is_null(), "{reply}");
        let conns = connections(&link, Kind::Emby);
        assert_eq!(conns.len(), 1);
        let conn = conns[0].clone();
        assert_eq!((conn.base.as_str(), conn.token.as_str(), conn.user.as_str(), conn.name.as_str()), (base.as_str(), "tok-1", "user1", "Alex"));

        let headers = adapter.headers(&core, &conn);
        let header = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        let tag = link.installation_tag();
        let signed_in = format!("Emby UserId=\"user1\", Client=\"jaskTV\", Device=\"jaskTV\", DeviceId=\"jasktv-{tag}\", Version=\"1.0\"");
        let unsigned = format!("Emby Client=\"jaskTV\", Device=\"jaskTV\", DeviceId=\"jasktv-{tag}\", Version=\"1.0\"");
        assert_eq!(header("Authorization"), Some(signed_in.as_str()));
        assert_eq!(header("X-Emby-Token"), Some("tok-1"));

        let catalog = adapter.refresh(&core, &conn).expect("Emby refresh");
        assert_eq!(catalog.files.len(), 1);
        let id = format!("{}item1", prefix(Kind::Emby, &conn));
        let f = &catalog.files[0];
        assert_eq!(f.id, id);
        assert_eq!(f.title.as_deref(), Some("Film"));
        assert_eq!(f.path, "Film.mkv");
        assert_eq!(f.kind, "movie");
        assert_eq!(f.tmdb, Some(123));
        assert_eq!(f.year, Some(2024));
        assert_eq!(f.duration, Some(60.0));
        assert_eq!(f.size, 1234);
        assert_eq!((f.video_width, f.video_height), (Some(1920), Some(1080)));
        assert_eq!(f.rating, Some(7.5));
        assert_eq!(f.genres, vec!["Drama".to_string()]);
        let poster = format!("/img/servers/emby/{}item1/Primary", prefix(Kind::Emby, &conn));
        let backdrop = format!("/img/servers/emby/{}item1/Backdrop", prefix(Kind::Emby, &conn));
        assert_eq!(f.poster.as_deref(), Some(poster.as_str()));
        assert_eq!(f.backdrop.as_deref(), Some(backdrop.as_str()));
        assert_eq!(adapter.image_url(&conn, "item1/Primary"), format!("{base}/emby/Items/item1/Images/Primary"));
        let position = catalog.positions.get(&format!("own:{id}")).expect("Emby position");
        assert_eq!(position["p"].as_i64(), Some(30_000));
        assert_eq!(position["d"].as_i64(), Some(60_000));
        assert_eq!(position["t"].as_i64(), Some(1_767_326_400_000));

        let rows = seen.lock().unwrap().clone();
        assert!(rows.iter().all(|r| r.url.starts_with("/emby/")), "{rows:?}");
        let login = rows.iter().find(|r| r.method == "POST").expect("login request");
        assert_eq!(login.url, "/emby/Users/AuthenticateByName");
        assert_eq!(login.auth.as_deref(), Some(unsigned.as_str()));
        assert_eq!(login.token, None);
        assert_eq!(serde_json::from_str::<Value>(&login.body).unwrap(), json!({"Username": "alex", "Pw": "pw"}));
        let gets: Vec<_> = rows.iter().filter(|r| r.method == "GET").collect();
        assert_eq!(gets.len(), 2);
        for r in gets {
            assert!(r.url.starts_with("/emby/Users/user1/Items?"), "{}", r.url);
            assert_eq!(r.auth.as_deref(), Some(signed_in.as_str()));
            assert_eq!(r.token.as_deref(), Some("tok-1"));
        }

        drop(adapter);
        drop(core);
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
