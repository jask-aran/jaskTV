//! Detecting an IPTV login for the import wizard: an Xtream login in one long address or in the separate fields, an M3U
//! list by the head of its text, or a Stalker portal when a MAC is given. Probing reuses the rules the playlists form
//! uses (`login_in`, `xtream_answer`, the M3U head) and only ever asks for login metadata or a list's head, never a stream.
//! The Stalker handshake is left to apply (through `add_playlist`), so previewing a portal touches nothing.

use super::PlaylistDraft;
use super::super::{agent_named, login_in, why_not, xtream_answer};
use crate::Core;
use serde_json::Value;

/// What the form's list check says when the head isn't a list, as in `add_playlist`.
const NOT_A_LIST: &str = "There’s no playlist at that address. It should be the link to an M3U file.";

/// The playlist a preview was given, checked enough to show what it is. `_core` stays unused: the Stalker handshake
/// runs only when the plan is applied.
pub(super) fn detect(_core: &Core, input: &Value) -> Result<PlaylistDraft, String> {
    detect_input(input)
}

fn detect_input(input: &Value) -> Result<PlaylistDraft, String> {
    let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (link, url, user, pass) = (text("link"), text("url"), text("username"), text("password"));
    let mac = {
        let m = text("mac");
        if m.is_empty() { text("macAddress") } else { m }
    };
    let kind = text("kind").to_ascii_uppercase();
    if !kind.is_empty() && !matches!(kind.as_str(), "XTREAM" | "M3U" | "STALKER") {
        return Err("That kind of playlist can’t be imported.".into());
    }
    let agent = {
        let a = text("userAgent");
        if a.is_empty() { text("agent") } else { a }
    };
    let agent = (!agent.is_empty()).then_some(agent);
    let name = text("name");
    let raw = if !link.is_empty() { link.clone() } else { url.clone() };
    if raw.is_empty() {
        return Err("Enter the playlist address".into());
    }
    if kind == "STALKER" || (!mac.is_empty() && kind != "XTREAM" && kind != "M3U") {
        if mac.is_empty() {
            return Err("Enter the MAC address".into());
        }
        let url = normalize(&raw)?.trim_end_matches('/').to_string();
        return Ok(draft(name, "STALKER", url, String::new(), String::new(), Some(mac), agent));
    }
    let addr = normalize(&raw)?;
    let ua = agent.as_deref().unwrap_or("");
    // A provider's one long address has its login in it; as Xtream it has the films and series too. Some give out an
    // M3U list from get.php while player_api.php isn't Xtream: when Xtream wasn't asked for, try the whole link too.
    if user.is_empty() && pass.is_empty() && kind != "M3U" {
        if let Some((server, u, p)) = login_in(&addr) {
            match xtream_answer(&server, &u, &p, &agent_named(ua, 10)) {
                Ok(()) => return Ok(draft(name, "XTREAM", server, u, p, None, agent)),
                Err(e) if kind == "XTREAM" => return Err(e),
                Err(e) => {
                    let list = addr.trim_end_matches('/').to_string();
                    if m3u_head(&list, &agent_named(ua, 15)).is_ok() {
                        return Ok(draft(name, "M3U", list, String::new(), String::new(), None, agent));
                    }
                    return Err(e);
                }
            }
        }
    }
    let addr = addr.trim_end_matches('/').to_string();
    if kind == "M3U" {
        m3u_head(&addr, &agent_named(ua, 15))?;
        return Ok(draft(name, "M3U", addr, String::new(), String::new(), None, agent));
    }
    if kind == "XTREAM" || !user.is_empty() || !pass.is_empty() {
        if user.is_empty() || pass.is_empty() {
            return Err("Enter the username and password".into());
        }
        let root = xtream_root(&addr);
        xtream_answer(&root, &user, &pass, &agent_named(ua, 10))?;
        return Ok(draft(name, "XTREAM", root, user, pass, None, agent));
    }
    if looks_like_stalker(&addr) {
        return Err("Enter the MAC address".into());
    }
    m3u_head(&addr, &agent_named(ua, 15))?;
    Ok(draft(name, "M3U", addr, String::new(), String::new(), None, agent))
}

/// Only web addresses: app-specific schemes pasted as a link are refused, not guessed at.
fn normalize(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Enter the playlist address".into());
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Ok(s.to_string())
    } else if s.contains("://") {
        Err("Only an http or https address can be imported.".into())
    } else {
        Ok(format!("http://{s}"))
    }
}

/// The server part of an Xtream address, without the API page or its trailing slash.
fn xtream_root(url: &str) -> String {
    let mut root = url.to_string();
    for cut in ["/player_api.php", "/panel_api.php", "/get.php", "/xmltv.php"] {
        root = root.split(cut).next().unwrap_or(&root).to_string();
    }
    root.trim_end_matches('/').to_string()
}

fn m3u_head(url: &str, agent: &ureq::Agent) -> Result<(), String> {
    match agent.get(url).call() {
        Ok(r) => {
            use std::io::Read as _;
            // As bytes: the cut can fall inside a letter, and older lists aren't UTF-8.
            let mut head = Vec::new();
            let _ = r.into_reader().take(4096).read_to_end(&mut head);
            let head = String::from_utf8_lossy(&head);
            if !head.trim_start_matches(|c: char| c == '\u{feff}' || c.is_whitespace()).to_lowercase().starts_with("#extm3u") {
                return Err(NOT_A_LIST.into());
            }
            Ok(())
        }
        Err(e) => Err(why_not(e)),
    }
}

/// A portal often names itself in its path; saying so avoids a list request to a page that isn't one.
fn looks_like_stalker(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path = lower.split('?').next().unwrap_or(&lower);
    lower.contains("stalker_portal") || path.ends_with("/c") || path.ends_with("/c/") || path.ends_with("/portal.php") || path.contains("/server/load.php")
}

fn draft(name: String, kind: &str, url: String, username: String, password: String, mac: Option<String>, agent: Option<String>) -> PlaylistDraft {
    let name = if name.is_empty() {
        url.split("://")
            .nth(1)
            .and_then(|r| r.split(|c| matches!(c, '/' | '?' | '#')).next())
            // A login in the address is never a name.
            .and_then(|h| h.rsplit('@').next())
            .filter(|h| !h.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| if kind == "M3U" { "Playlist".into() } else { "Provider".into() })
    } else {
        name
    };
    PlaylistDraft { name, kind: kind.to_string(), url, username, password, mac, agent }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// A pretend provider that records every address asked for, so a test can see nothing but metadata was requested.
    fn serve(reply: impl Fn(&str) -> (u16, &'static str) + Send + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_thread = seen.clone();
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let url = r.url().to_string();
                seen_thread.lock().unwrap().push(url.clone());
                let (code, body) = reply(&url);
                let _ = r.respond(tiny_http::Response::from_string(body).with_status_code(code));
            }
        });
        (base, seen)
    }

    /// `unwrap_err` would need `PlaylistDraft: Debug`, which another job's type needn't carry.
    fn refused(input: &Value) -> String {
        match detect_input(input) {
            Ok(_) => panic!("accepted {input}"),
            Err(e) => e,
        }
    }

    #[test]
    fn xtream_logins_are_found_in_one_long_link_or_in_the_fields() {
        let ok = r#"{"user_info":{"auth":1,"status":"Active"}}"#;
        let (base, asked) = serve(move |url| if url.starts_with("/player_api.php?") { (200, ok) } else { (404, "") });
        let link = format!("{base}/get.php?username=alice&password=s3cret&type=m3u_plus");
        let from_link = detect_input(&json!({ "link": link })).unwrap();
        assert_eq!((from_link.kind.as_str(), from_link.url.as_str(), from_link.username.as_str(), from_link.password.as_str()), ("XTREAM", base.as_str(), "alice", "s3cret"));
        let fields = detect_input(&json!({ "url": format!("{base}/player_api.php"), "username": "alice", "password": "s3cret" })).unwrap();
        assert_eq!((fields.kind.as_str(), fields.url.as_str(), fields.username.as_str(), fields.password.as_str()), ("XTREAM", base.as_str(), "alice", "s3cret"));
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        assert!(asked.iter().all(|u| u == "/player_api.php?username=alice&password=s3cret"), "only the login check, never a stream: {asked:?}");
    }

    #[test]
    fn an_m3u_list_is_known_by_its_head_and_other_answers_are_refused() {
        let (base, asked) = serve(|url| match url {
            "/list.m3u" => (200, "\u{feff}\n#EXTM3U\n#EXTINF:-1,One\nhttp://stream.example/1.ts\n"),
            "/plain" => (200, "#EXTINF:-1,One\nhttp://stream.example/1.ts\n"),
            "/forwarded" => (200, "#EXTM3U\n#EXT-X-TARGETDURATION:4\n"),
            "/page" => (200, "<html>login</html>"),
            "/json" => (200, r#"{"error":"login failed"}"#),
            "/empty" => (200, ""),
            _ => (404, ""),
        });
        let list = format!("{base}/list.m3u");
        let linked = detect_input(&json!({ "link": list })).unwrap();
        assert_eq!((linked.kind.as_str(), linked.url.as_str(), linked.username.as_str(), linked.mac.as_deref()), ("M3U", list.as_str(), "", None));
        let forwarded = format!("{base}/forwarded");
        let bare = detect_input(&json!({ "url": forwarded })).unwrap();
        assert_eq!((bare.kind.as_str(), bare.url.as_str()), ("M3U", forwarded.as_str()));
        for bad in ["/plain", "/page", "/json", "/empty", "/missing"] {
            let err = refused(&json!({ "link": format!("{base}{bad}") }));
            assert!(err.contains("M3U") || err.contains("nothing at that address"), "{bad}: {err}");
            assert!(!err.contains(&base), "{bad}: {err}");
        }
        let guard = asked.lock().unwrap();
        let asked: Vec<&str> = guard.iter().map(String::as_str).collect();
        assert_eq!(asked, ["/list.m3u", "/forwarded", "/plain", "/page", "/json", "/empty", "/missing"], "only the list heads were asked for, never a stream");
    }

    #[test]
    fn a_get_php_list_still_works_when_player_api_is_not_xtream() {
        let (base, asked) = serve(|url| match url.split('?').next().unwrap_or(url) {
            "/player_api.php" => (404, ""),
            "/get.php" => (200, "#EXTM3U\n#EXTINF:-1,One\nhttp://stream.example/1.ts\n"),
            _ => (404, ""),
        });
        let link = format!("{base}/get.php?username=u&password=p&type=m3u_plus");
        let draft = detect_input(&json!({ "link": link })).unwrap();
        assert_eq!((draft.kind.as_str(), draft.url.as_str(), draft.username.as_str(), draft.password.as_str()), ("M3U", link.as_str(), "", ""));
        let guard = asked.lock().unwrap();
        let asked: Vec<&str> = guard.iter().map(String::as_str).collect();
        assert_eq!(asked, ["/player_api.php?username=u&password=p", "/get.php?username=u&password=p&type=m3u_plus"]);
    }

    #[test]
    fn a_list_is_not_mistaken_for_a_portal_because_the_form_sends_an_empty_mac() {
        let (base, asked) = serve(|url| if url == "/lists/abc" { (200, "#EXTM3U\n") } else { (404, "") });
        let link = format!("{base}/lists/abc");
        let draft = detect_input(&json!({ "url": link, "username": "", "password": "", "mac": "" })).unwrap();
        assert_eq!((draft.kind.as_str(), draft.url.as_str()), ("M3U", link.as_str()));
        assert_eq!(*asked.lock().unwrap(), vec!["/lists/abc".to_string()]);
    }

    #[test]
    fn a_query_in_the_address_never_becomes_the_playlists_name() {
        let (base, _) = serve(|_| (200, "#EXTM3U\n"));
        let host = base.strip_prefix("http://").unwrap().to_string();
        let link = format!("{base}?username=u&password=SECRET");
        let draft = detect_input(&json!({ "link": link })).unwrap();
        assert_eq!(draft.kind.as_str(), "M3U");
        assert_eq!(draft.name, host);
        assert!(!draft.name.contains("SECRET") && !draft.name.contains('?'));
    }

    #[test]
    fn a_portal_needs_a_mac_and_the_handshake_waits_for_confirm() {
        let (base, asked) = serve(|_| (200, "#EXTM3U\n"));
        let portal = format!("{base}/stalker_portal/c/");
        let mac = "00:1A:79:12:34:56";
        assert_eq!(refused(&json!({ "url": portal, "mac": "" })), "Enter the MAC address");
        assert_eq!(refused(&json!({ "kind": "STALKER", "url": portal })), "Enter the MAC address");
        let draft = detect_input(&json!({ "url": portal, "mac": mac })).unwrap();
        let stalker_url = format!("{base}/stalker_portal/c");
        assert_eq!((draft.kind.as_str(), draft.url.as_str(), draft.mac.as_deref(), draft.username.as_str(), draft.password.as_str()), ("STALKER", stalker_url.as_str(), Some(mac), "", ""));
        let told = detect_input(&json!({ "kind": "STALKER", "url": portal, "mac": mac })).unwrap();
        assert_eq!((told.kind.as_str(), told.mac.as_deref()), ("STALKER", Some(mac)));
        assert!(asked.lock().unwrap().is_empty(), "the handshake runs on apply, through add_playlist");
    }

    #[test]
    fn errors_never_show_a_login_or_an_address() {
        let no = r#"{"user_info":{"auth":0}}"#;
        let (base, _) = serve(move |url| if url.starts_with("/player_api.php?") { (200, no) } else { (401, "") });
        let err = refused(&json!({ "link": format!("{base}/get.php?username=alice&password=TOPSECRET99") }));
        assert_eq!(err, "The username or password isn’t right.");
        assert!(!err.contains("TOPSECRET99") && !err.contains("alice"));
        let err = refused(&json!({ "link": format!("{base}/private/list.m3u?password=TOPSECRET99") }));
        assert_eq!(err, "The provider refused. Check the username and password.");
        assert!(!err.contains("TOPSECRET99") && !err.contains(&base));
        let err = refused(&json!({ "link": "ftp://alice:TOPSECRET99@host.example/list.m3u" }));
        assert_eq!(err, "Only an http or https address can be imported.");
        assert!(!err.contains("TOPSECRET99") && !err.contains("alice") && !err.contains("host.example"));
        let err = refused(&json!({ "link": format!("{base}/get.php?username=alice") }));
        assert!(!err.contains("alice") && !err.contains(&base));
    }
}
