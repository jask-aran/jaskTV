//! Silo: Jellyfin-compatible routes, `user#profile` / `password#pin` sign-in, and six-digit Quick Connect at `/activate`.

use super::{media_browser_auth, Compat, Dialect, Kind, ServerAdapter};
use std::sync::Arc;

fn dialect() -> Dialect {
    Dialect {
        kind: Kind::Silo,
        label: "Silo",
        // Silo serves the Jellyfin routes at the root of its Jellyfin-compatible address.
        api_base: "",
        auth: media_browser_auth,
        token_header: "Authorization",
        quick_connect: true,
        // Approve the code at the server's /activate page; that is the instruction Silo documents.
        activate: true,
    }
}

pub(super) fn adapter() -> Arc<dyn ServerAdapter> {
    Arc::new(Compat::new(dialect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::emby::{test_core, test_movie};
    use super::super::{prefix, Connection, Servers};
    use serde_json::{json, Value};
    use std::io::Read;
    use std::sync::Mutex;

    #[derive(Clone)]
    struct Seen {
        method: String,
        url: String,
        auth: Option<String>,
        token: Option<String>,
        body: String,
    }

    fn fake_server(
        seen: Arc<Mutex<Vec<Seen>>>,
        reply: impl Fn(&str, &str, &Value) -> (u16, Value) + Send + 'static,
    ) -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        std::thread::spawn(move || {
            for mut r in server.incoming_requests() {
                let method = r.method().as_str().to_string();
                let url = r.url().to_string();
                let auth = r.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.as_str().to_string());
                let token = r.headers().iter().find(|h| h.field.equiv("X-Emby-Token")).map(|h| h.value.as_str().to_string());
                let mut body = String::new();
                let _ = r.as_reader().read_to_string(&mut body);
                let parsed = serde_json::from_str::<Value>(&body).unwrap_or(Value::Null);
                seen.lock().unwrap().push(Seen {
                    method: method.clone(),
                    url: url.clone(),
                    auth,
                    token,
                    body,
                });
                let (code, value) = reply(&method, &url, &parsed);
                let head = tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap();
                let _ = r.respond(tiny_http::Response::from_string(value.to_string()).with_status_code(code).with_header(head));
            }
        });
        base
    }

    #[test]
    fn silo_signs_in_with_profile_and_pin_verbatim() {
        let (link, core, dir) = test_core("silo-login");
        let adapter = adapter();
        assert_eq!(adapter.kind(), Kind::Silo);
        let seen = Arc::new(Mutex::new(Vec::<Seen>::new()));
        let base = fake_server(seen.clone(), |method, url, _| {
            if method == "POST" && url == "/Users/AuthenticateByName" {
                (200, json!({"AccessToken": "tok-2", "User": {"Id": "user1", "Name": "Sam"}}))
            } else {
                (404, json!({}))
            }
        });

        let ask = json!({"address": base, "username": "sam#Alex", "password": "open#4321"}).to_string();
        let (code, reply) = adapter.action(&core, "password", Some(ask.as_bytes()));
        assert_eq!(code, 200);
        assert!(reply["error"].is_null(), "{reply}");
        let conns = super::super::connections(&link, Kind::Silo);
        assert_eq!(conns.len(), 1);
        let conn = conns[0].clone();
        assert_eq!((conn.base.as_str(), conn.token.as_str(), conn.user.as_str(), conn.name.as_str()), (base.as_str(), "tok-2", "user1", "Sam"));

        let rows = seen.lock().unwrap().clone();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!((row.method.as_str(), row.url.as_str()), ("POST", "/Users/AuthenticateByName"));
        let tag = link.installation_tag();
        let unsigned = format!("MediaBrowser Client=\"jaskTV\", Device=\"jaskTV\", DeviceId=\"jasktv-{tag}\", Version=\"1.0\"");
        assert_eq!(row.auth.as_deref(), Some(unsigned.as_str()));
        assert_eq!(row.token, None);
        let body: Value = serde_json::from_str(&row.body).unwrap();
        assert_eq!(body, json!({"Username": "sam#Alex", "Pw": "open#4321"}), "profile and PIN stay verbatim");

        let headers = adapter.headers(&core, &conn);
        let signed = format!("{unsigned}, Token=\"tok-2\"");
        assert_eq!(headers, vec![("Authorization".to_string(), signed)]);

        drop(adapter);
        drop(core);
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn silo_quick_connect_shows_a_six_digit_code_and_the_activate_page() {
        let (link, core, dir) = test_core("silo-quick");
        let adapter = adapter();
        let seen = Arc::new(Mutex::new(Vec::<Seen>::new()));
        let base = fake_server(seen.clone(), |method, url, _| {
            if method == "POST" && url == "/QuickConnect/Initiate" {
                (200, json!({"Code": "482913", "Secret": "quick-secret"}))
            } else {
                (404, json!({}))
            }
        });

        let ask = json!({"address": base}).to_string();
        let (code, reply) = adapter.action(&core, "quick-start", Some(ask.as_bytes()));
        assert_eq!(code, 200);
        assert!(reply["error"].is_null(), "{reply}");
        let shown = reply["code"].as_str().expect("Quick Connect code");
        assert_eq!(shown, "482913");
        assert!(shown.len() == 6 && shown.bytes().all(|b| b.is_ascii_digit()), "{shown}");
        let activate = format!("{base}/activate");
        assert_eq!(reply["activate"].as_str(), Some(activate.as_str()));
        assert!(reply["instructions"].as_str().unwrap_or("").contains(activate.as_str()), "{reply}");

        let rows = seen.lock().unwrap().clone();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!((row.method.as_str(), row.url.as_str()), ("POST", "/QuickConnect/Initiate"));
        let tag = link.installation_tag();
        let unsigned = format!("MediaBrowser Client=\"jaskTV\", Device=\"jaskTV\", DeviceId=\"jasktv-{tag}\", Version=\"1.0\"");
        assert_eq!(row.auth.as_deref(), Some(unsigned.as_str()));
        assert_eq!(row.token, None);

        drop(adapter);
        drop(core);
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn silo_refreshes_the_same_way_as_jellyfin_with_its_own_prefix() {
        let (link, core, dir) = test_core("silo-refresh");
        let adapter = adapter();
        let seen = Arc::new(Mutex::new(Vec::<Seen>::new()));
        let base = fake_server(seen.clone(), |method, url, _| {
            let path = url.split('?').next().unwrap_or("");
            if method == "GET" && path == "/Users/sam%23Alex/Items" {
                let items = if url.contains("IncludeItemTypes=Series") { json!([]) } else { json!([test_movie("item1", "Film")]) };
                (200, json!({"Items": items}))
            } else {
                (404, json!({}))
            }
        });
        let conn = Connection {
            key: "siloConnection:test".into(),
            base: base.clone(),
            token: "tok-3".into(),
            user: "sam#Alex".into(),
            name: "Silo".into(),
        };
        let catalog = adapter.refresh(&core, &conn).expect("Silo refresh");
        assert!(catalog.connection == Some(conn.clone()), "the connection is kept");
        assert_eq!(catalog.files.len(), 1);
        let id = format!("{}item1", prefix(Kind::Silo, &conn));
        assert_eq!(id, "silo-test-item1");
        let f = &catalog.files[0];
        assert_eq!(f.id, id);
        assert_eq!(f.title.as_deref(), Some("Film"));
        assert_eq!(f.tmdb, Some(123));
        assert_eq!(f.duration, Some(60.0));
        assert_eq!(f.poster.as_deref(), Some("/img/servers/silo/silo-test-item1/Primary"));
        assert_eq!(adapter.image_url(&conn, "item1/Primary"), format!("{base}/Items/item1/Images/Primary"));
        let position = catalog.positions.get("own:silo-test-item1").expect("Silo position");
        assert_eq!(position["p"].as_i64(), Some(30_000));
        assert_eq!(position["d"].as_i64(), Some(60_000));
        assert_eq!(position["t"].as_i64(), Some(1_767_326_400_000));

        let rows = seen.lock().unwrap().clone();
        assert_eq!(rows.len(), 2, "Series then videos");
        let tag = link.installation_tag();
        let signed = format!("MediaBrowser Client=\"jaskTV\", Device=\"jaskTV\", DeviceId=\"jasktv-{tag}\", Version=\"1.0\", Token=\"tok-3\"");
        for row in &rows {
            assert_eq!(row.method, "GET");
            assert!(row.url.starts_with("/Users/sam%23Alex/Items?"), "{}", row.url);
            assert!(!row.url.starts_with("/emby/"), "Silo has no /emby base");
            assert_eq!(row.auth.as_deref(), Some(signed.as_str()));
            assert_eq!(row.token, None, "Silo uses the MediaBrowser Token parameter");
        }

        drop(adapter);
        drop(core);
        drop(link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn silo_never_uses_udp_discovery() {
        let (_link, core, dir) = test_core("silo-discover");
        let adapter = adapter();
        let (code, reply) = adapter.action(&core, "discover", None);
        assert_eq!(code, 200);
        assert_eq!(reply["error"], "Unknown Silo action.");
        assert!(reply.get("servers").is_none());
        let mut servers = Servers::new(dir.join("cache"));
        servers.register(adapter.clone());
        let (code, reply) = servers.action(&core, Kind::Silo, "discover", None);
        assert_eq!(code, 200);
        assert_eq!(reply, json!({"servers": []}));
        drop(adapter);
        drop(core);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
