//! Who a request is from. Being on this machine proves nothing: any website open in a browser here, any other
//! program (on Android, any other app) and a tunnel's visitors all arrive from 127.0.0.1. So every request proves it
//! may use core with one of:
//!  - the access secret or a paired client's token, as a path prefix (`/s/<token>/…`) or a Bearer header;
//!  - in an app that runs core inside itself, the token made for this launch (see `embedded`), sent the same ways;
//!  - in a browser on the server's own pages, a cookie, given in exchange for a one-time link (see [Tickets]).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The headers [browser] and [known_host] look at.
#[derive(Default)]
pub struct From<'a> {
    pub host: &'a str,
    pub cookie: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub fetch_site: Option<&'a str>,
}

const COOKIE: &str = "jasktv-server";

/// Whether this is a browser holding the server's cookie, on the server's own pages. The cookie is SameSite=Strict, but
/// "site" ignores ports, so a page on another port of this machine could still send it: those are refused here.
pub fn browser(from: &From, expected: &str) -> bool {
    let held = from.cookie.is_some_and(|c| {
        c.split(';')
            .filter_map(|p| p.trim().split_once('='))
            .any(|(k, v)| k == COOKIE && !expected.is_empty() && v == expected)
    });
    held && from
        .fetch_site
        .is_none_or(|s| matches!(s, "same-origin" | "none"))
        && from.origin.is_none_or(|o| {
            o.strip_prefix("http://")
                .or(o.strip_prefix("https://"))
                .is_some_and(|h| h.eq_ignore_ascii_case(from.host))
        })
}

pub fn set_cookie(value: &str) -> String {
    format!("{COOKIE}={value}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict")
}

/// Whether `host` (a Host header) is an address this server is really known by: an IP address, a home-network or
/// tailnet name, or one from its config. A website that points its own name at this machine to read the open pages
/// (DNS rebinding) sends that name here.
pub fn known_host(host: &str, configured: &[String]) -> bool {
    let name = crate::search::host_only(host)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let bare = name.trim_start_matches('[').trim_end_matches(']');
    if bare.is_empty() || bare.parse::<std::net::IpAddr>().is_ok() || !bare.contains('.') {
        return true;
    }
    // Names no website can have (reserved, or a router's own), and Tailscale's, which only it hands out.
    [".local", ".lan", ".home", ".internal", ".home.arpa", ".ts.net", ".localhost", ".localdomain", ".intranet", ".private",
        ".corp", ".fritz.box"]
        .iter()
        .any(|end| bare.ends_with(end))
        || configured.iter().any(|c| {
            let c = c.split_once("://").map_or(c.as_str(), |(_, r)| r);
            crate::search::host_only(c.split('/').next().unwrap_or("")).eq_ignore_ascii_case(bare)
        })
}

/// One-time links that sign a browser in to the server's own pages, so the access secret stays out of addresses and
/// history. Each works once, for a minute.
#[derive(Default)]
pub struct Tickets(Mutex<Vec<(String, Instant)>>);

impl Tickets {
    pub fn issue(&self) -> String {
        let ticket = jasktv_engine::crypto::random_secret(24);
        let mut held = self.0.lock().unwrap();
        held.retain(|(_, until)| *until > Instant::now());
        held.push((ticket.clone(), Instant::now() + Duration::from_secs(60)));
        ticket
    }

    pub fn take(&self, ticket: &str) -> bool {
        let mut held = self.0.lock().unwrap();
        held.retain(|(_, until)| *until > Instant::now());
        let before = held.len();
        held.retain(|(t, _)| t != ticket);
        held.len() != before
    }
}

/// The file at `parts` under `root`, never one outside it. The parts come from a decoded address: on Windows `\`
/// separates folders too, and `C:…` would replace the whole path. The real path is checked as well (links).
pub fn file_under(root: &Path, parts: &[&str]) -> Option<PathBuf> {
    let mut file = root.to_path_buf();
    for p in parts.iter().filter(|p| !p.is_empty()) {
        if matches!(*p, "." | "..") || p.contains(['/', '\\', ':']) || p.contains(char::is_control) {
            return None;
        }
        file.push(p);
    }
    if file.is_dir() {
        file.push("index.html");
    }
    let real = file.canonicalize().ok()?;
    (real.is_file() && real.starts_with(root.canonicalize().ok()?)).then_some(real)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_stay_under_their_folder() {
        let dir = std::env::temp_dir().join(format!("jasktv-web-{}", std::process::id()));
        let root = dir.join("web");
        std::fs::create_dir_all(root.join("snippets")).unwrap();
        std::fs::write(dir.join("state.json"), "secret").unwrap();
        std::fs::write(root.join("index.html"), "page").unwrap();
        std::fs::write(root.join("snippets").join("a.js"), "js").unwrap();
        let read = |parts: &[&str]| file_under(&root, parts).map(|f| std::fs::read_to_string(f).unwrap());
        assert_eq!(read(&[]).as_deref(), Some("page"));
        assert_eq!(read(&[""]).as_deref(), Some("page"));
        assert_eq!(read(&["snippets", "a.js"]).as_deref(), Some("js"));
        let absolute = dir.join("state.json").display().to_string();
        for bad in [
            &["..", "state.json"][..],
            &["..\\state.json"],
            &["../state.json"],
            &["snippets\\..\\..\\state.json"],
            &["C:\\Windows\\win.ini"],
            &["C:", "Windows", "win.ini"],
            &["index.html::$DATA"],
            &["\\\\host\\share\\x"],
            &["index.html\0"],
            &["missing.js"],
            &[absolute.as_str()],
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("state.json"), root.join("link.json")).unwrap();
            assert_eq!(read(&["link.json"]), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_servers_own_pages_use_the_cookie() {
        let own = From { host: "localhost:7000", cookie: Some("a=1; jasktv-server=good"), ..Default::default() };
        assert!(browser(&own, "good"));
        assert!(!browser(&own, "other"));
        assert!(!browser(&From { cookie: Some("jasktv-server="), ..Default::default() }, ""));
        let from = |origin, fetch_site| From { origin, fetch_site, host: own.host, cookie: own.cookie };
        assert!(browser(&from(Some("http://localhost:7000"), Some("same-origin")), "good"));
        assert!(browser(&from(None, Some("none")), "good"));
        assert!(!browser(&from(Some("http://localhost:3000"), Some("same-site")), "good"));
        assert!(!browser(&from(Some("http://localhost:3000"), None), "good"));
        assert!(!browser(&from(None, Some("cross-site")), "good"));
        assert!(!browser(&from(Some("null"), None), "good"));
    }

    #[test]
    fn a_website_name_is_not_this_server() {
        let own = ["https://tv.example.com/".to_string()];
        for ok in ["127.0.0.1:7000", "localhost:7000", "[::1]:7000", "192.168.1.20:7000", "desk:7000", "desk.local:7000",
            "desk.tail1.ts.net", "desk.fritz.box:7000", "desk.localdomain", "tv.example.com", "TV.example.com:443"] {
            assert!(known_host(ok, &own), "{ok}");
        }
        for bad in ["evil.example:7000", "evilfritz.box", "evil.box", "tv.example.com.evil.net", "127.0.0.1.nip.io:7000"] {
            assert!(!known_host(bad, &own), "{bad}");
        }
    }

    #[test]
    fn a_ticket_works_once() {
        let t = Tickets::default();
        let a = t.issue();
        assert!(!t.take("nope"));
        assert!(t.take(&a));
        assert!(!t.take(&a));
    }
}
