//! Reading a Stremio account once for an import: sign in, then its add-on collection and its library.
//!
//! The account's API is only described by Stremio's client: `POST /api/login` gives an `authKey`,
//! `/api/addonCollectionGet` gives `{addons:[{transportUrl,…}],lastModified}` and `/api/datastoreGet`
//! for `libraryItem` gives the library as a list. The key is used for those two calls and dropped;
//! the password is never kept, logged or put in an error.

use serde_json::{json, Value};
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

const API: &str = "https://api.strem.io/api";
/// A library larger than this isn't imported whole: the plan would only be a memory spike.
const MOST_ITEMS: usize = 20_000;
const LARGEST: u64 = 16 << 20;

/// What an import needs from Stremio, before any of it is turned into local records.
pub(super) struct RawStremio {
    pub addons: Vec<String>,
    pub items: Vec<Value>,
}

impl std::fmt::Debug for RawStremio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawStremio").field("addons", &self.addons.len()).field("items", &self.items.len()).finish()
    }
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(8))
            .timeout(Duration::from_secs(20))
            .user_agent("jaskTV")
            .build()
    })
}

/// A fixed reason, never anything Stremio said back: an error body can quote what was sent.
fn refused(path: &str, status: Option<u16>) -> String {
    if path == "login" && matches!(status, None | Some(401 | 403)) {
        "Stremio didn’t take that email and password.".into()
    } else if let Some(code) = status {
        format!("Stremio answered with error {code}.")
    } else {
        "Stremio refused the request.".into()
    }
}

fn post(agent: &ureq::Agent, base: &str, path: &str, body: Value) -> Result<Value, String> {
    let sent = agent.post(&format!("{base}/{path}")).set("Content-Type", "application/json").send_string(&body.to_string());
    let reply = match sent {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => return Err(refused(path, Some(code))),
        Err(ureq::Error::Transport(_)) => return Err("Couldn’t reach Stremio. Check your connection and try again.".into()),
    };
    let mut bytes = Vec::new();
    reply.into_reader().take(LARGEST).read_to_end(&mut bytes).map_err(|_| "Stremio’s answer stopped halfway.".to_string())?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "Stremio’s answer wasn’t what was expected.".to_string())?;
    if let Some(result) = v.get("result") {
        return Ok(result.clone());
    }
    if v.get("error").is_some() {
        return Err(refused(path, None));
    }
    Err("Stremio’s answer wasn’t what was expected.".into())
}

fn fetch_at(base: &str, email: &str, password: &str) -> Result<RawStremio, String> {
    let agent = agent();
    let login = post(agent, base, "login", json!({ "type": "Login", "email": email, "password": password, "facebook": false }))?;
    let key = login["authKey"].as_str().filter(|k| !k.is_empty()).ok_or("Stremio didn’t answer with a sign-in.")?;
    let collection = post(agent, base, "addonCollectionGet", json!({ "type": "AddonCollectionGet", "authKey": key, "update": true }))?;
    let list = collection["addons"].as_array().or_else(|| collection.as_array()).ok_or("Stremio’s add-ons weren’t what was expected.")?;
    let mut addons = Vec::new();
    for a in list {
        let url = a["transportUrl"].as_str().or_else(|| a["manifestUrl"].as_str()).or_else(|| a.as_str()).map(str::trim).unwrap_or("");
        // Missing or bad addresses stay as empty/bad entries so the preview counts them and apply reports each failure.
        addons.push(url.to_string());
    }
    let library = post(agent, base, "datastoreGet", json!({ "type": "DatastoreGet", "authKey": key, "collection": "libraryItem", "ids": [], "all": true }))?;
    let items = library.as_array().ok_or("Stremio’s library wasn’t what was expected.")?;
    if items.len() > MOST_ITEMS {
        return Err(format!("Stremio’s library has more than {MOST_ITEMS} items, so it wasn’t imported."));
    }
    Ok(RawStremio { addons, items: items.clone() })
}

/// Signs in once and reads both the add-on collection and the library. The password is only sent in the
/// login call; the sign-in key only goes back to Stremio in the two reads.
pub(super) fn fetch(email: &str, password: &str) -> Result<RawStremio, String> {
    let email = email.trim();
    if email.is_empty() || password.is_empty() {
        return Err("Enter your Stremio email and password.".into());
    }
    fetch_at(API, email, password)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tiny_http::{Header, Response, Server};

    fn pretend(login: u16, answer: Value) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}/api", server.server_addr());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut r in server.incoming_requests() {
                let mut body = String::new();
                let _ = r.as_reader().read_to_string(&mut body);
                let path = r.url().trim_start_matches("/api/").to_string();
                log.lock().unwrap().push((path.clone(), body));
                let (code, out) = match path.as_str() {
                    "login" => (login, answer.get("login").cloned().unwrap_or(Value::Null)),
                    "addonCollectionGet" => (200, answer.get("addons").cloned().unwrap_or(Value::Null)),
                    "datastoreGet" => (200, answer.get("items").cloned().unwrap_or(Value::Null)),
                    _ => (404, json!({ "error": { "message": "no", "code": 404 } })),
                };
                let text = out.to_string();
                let _ = r.respond(Response::from_string(text).with_status_code(code).with_header(Header::from_bytes("Content-Type", "application/json").unwrap()));
            }
        });
        (base, seen)
    }

    #[test]
    fn a_favourite_stream_is_read_from_the_stremio_account() {
        let good = json!({
            "login": { "result": { "authKey": "account-key", "user": { "id": "u", "email": "sam@example.test" } } },
            "addons": { "result": { "addons": [
                { "transportUrl": "https://one.example/manifest.json", "manifest": { "id": "one" } },
                { "transportUrl": "https://two.example/key/manifest.json", "manifest": { "id": "two" } }
            ], "lastModified": "2026-01-01T00:00:00Z" } },
            "items": { "result": [
                { "_id": "tt0133093", "name": "The Matrix", "type": "movie", "removed": false, "state": { "timeOffset": 1000 } },
                { "_id": "tt0944947", "name": "Game of Thrones", "type": "series", "removed": true, "state": {} }
            ] }
        });
        let (base, seen) = pretend(200, good);
        let raw = fetch_at(&base, "sam@example.test", "correct horse battery staple").unwrap();
        assert_eq!(raw.addons, ["https://one.example/manifest.json", "https://two.example/key/manifest.json"]);
        assert_eq!(raw.items.len(), 2);
        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["login", "addonCollectionGet", "datastoreGet"]);
        let body: Value = serde_json::from_str(&calls[0].1).unwrap();
        assert_eq!((body["type"].as_str(), body["email"].as_str(), body["password"].as_str()), (Some("Login"), Some("sam@example.test"), Some("correct horse battery staple")));
        assert!(calls[1].1.contains("\"AddonCollectionGet\"") && calls[1].1.contains("\"authKey\":\"account-key\""));
        assert!(calls[2].1.contains("\"collection\":\"libraryItem\"") && calls[2].1.contains("\"all\":true"));
    }

    #[test]
    fn a_bad_login_is_refused_without_saying_the_password() {
        let (base, _) = pretend(401, json!({ "error": { "message": "wrong password correct horse battery staple", "code": 401 } }));
        let err = fetch_at(&base, "sam@example.test", "correct horse battery staple").unwrap_err();
        assert_eq!(err, "Stremio didn’t take that email and password.");
        assert!(!err.contains("correct horse") && !err.contains("sam@example.test"));
    }

    #[test]
    fn an_answer_that_echoes_the_password_is_not_repeated() {
        let (base, _) = pretend(200, json!({ "login": { "error": { "message": "correct horse battery staple", "code": 1 } } }));
        let err = fetch_at(&base, "sam@example.test", "correct horse battery staple").unwrap_err();
        assert!(!err.contains("correct horse") && !err.contains("account-key"));
        let (base, _) = pretend(200, json!({ "login": { "result": { "authKey": "account-key" } }, "addons": { "result": { "oops": true } } }));
        let err = fetch_at(&base, "sam@example.test", "correct horse battery staple").unwrap_err();
        assert!(!err.contains("correct horse") && !err.contains("account-key"));
    }

    #[test]
    fn an_offline_stremio_is_refused_plainly() {
        let took = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = took.local_addr().unwrap();
        drop(took);
        let err = fetch_at(&format!("http://{at}/api"), "sam@example.test", "correct horse battery staple").unwrap_err();
        assert_eq!(err, "Couldn’t reach Stremio. Check your connection and try again.");
        assert!(!err.contains("correct horse") && !err.contains("sam@example.test"));
    }

    #[test]
    fn a_stremio_answer_keeps_no_debug_of_its_addresses() {
        let raw = RawStremio { addons: vec!["https://private.example/keys=1/manifest.json".into()], items: vec![json!({ "_id": "tt1" })] };
        let text = format!("{raw:?}");
        assert!(!text.contains("private.example") && !text.contains("keys=1") && text.contains("addons: 1"));
    }

    #[test]
    fn an_oversized_library_is_refused_not_truncated() {
        let items: Vec<Value> = (0..=MOST_ITEMS).map(|i| json!({ "_id": format!("tt{i}"), "type": "movie" })).collect();
        let answer = json!({
            "login": { "result": { "authKey": "account-key" } },
            "addons": { "result": { "addons": [] } },
            "items": { "result": items }
        });
        let (base, _) = pretend(200, answer);
        let err = fetch_at(&base, "sam@example.test", "correct horse battery staple").unwrap_err();
        assert_eq!(err, format!("Stremio’s library has more than {MOST_ITEMS} items, so it wasn’t imported."));
        assert!(!err.contains("correct horse") && !err.contains("account-key"));
    }

    #[test]
    fn descriptors_without_a_good_address_are_kept_for_the_apply_report() {
        let answer = json!({
            "login": { "result": { "authKey": "account-key" } },
            "addons": { "result": { "addons": [
                { "transportUrl": "https://one.example/manifest.json" },
                { "manifest": { "id": "missing" } },
                { "transportUrl": "not a url" }
            ] } },
            "items": { "result": [] }
        });
        let (base, _) = pretend(200, answer);
        let raw = fetch_at(&base, "sam@example.test", "correct horse battery staple").unwrap();
        assert_eq!(raw.addons, ["https://one.example/manifest.json", "", "not a url"]);
    }
}
