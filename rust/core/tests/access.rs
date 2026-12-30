//! Core running inside an app, asked over HTTP by everyone who can reach its port: its own app (the address it was
//! given), a website open in a browser on the same machine, and another program there.

fn status(r: Result<ureq::Response, ureq::Error>) -> (u16, Option<String>, String) {
    let r = match r {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(e) => panic!("{e}"),
    };
    let open = r.header("Access-Control-Allow-Origin").map(str::to_string);
    (r.status(), open, r.into_string().unwrap_or_default())
}

#[test]
fn only_the_app_that_started_core_can_use_it() {
    let dir = std::env::temp_dir().join(format!("jasktv-access-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(dir.join("web").join("index.html"), "the web client").unwrap();
    let app = jasktv_core::embedded(dir.clone()).unwrap();
    let port = app.split("/s/").next().unwrap().to_string();
    assert_ne!(app, port, "the address carries a token");

    // The app itself.
    for path in ["/health", "/api/playlists", "/api/settings", "/web/", "/media"] {
        assert_eq!(status(ureq::get(&format!("{app}{path}")).call()).0, 200, "{path}");
    }
    // Settings has all the dashboard did, so inside an app there is none.
    assert_eq!(status(ureq::get(&format!("{app}/admin")).call()).0, 404);
    let bearer = format!("Bearer {}", app.rsplit('/').next().unwrap());
    let api = ureq::get(&format!("{port}/api/playlists")).set("Authorization", &bearer);
    assert_eq!(status(api.call()).0, 200);

    // Everyone else on this machine: refused, and no page may read the refusal.
    for path in ["/", "/api/playlists", "/api/settings", "/web/", "/media", "/admin", "/img/t/p/w92/x.jpg", "/api/direct?k=a",
        "/api/stream?k=a", "/s/wrong/api/playlists", "/s//api/playlists", "/torrent/x?link=a&index=1", "/open?t=x"] {
        let (code, open, _) = status(ureq::get(&format!("{port}{path}")).call());
        assert_eq!((code, open), (401, None), "{path}");
    }
    // A website's plain-text POST, which a browser sends without asking first.
    for path in ["/account/pair-approve", "/account/login", "/account/logout", "/account/invite-start", "/api/playlists",
        "/admin/update", "/admin/open-link", "/admin/pair-code", "/pair-begin", "/pair"] {
        let post = ureq::post(&format!("{port}{path}")).set("Origin", "https://evil.example").set("Content-Type", "text/plain");
        assert_eq!(status(post.send_string(r#"{"code":"ABCDEFGH","fingerprint":"123456"}"#)).0, 401, "{path}");
    }
    // Health says only that core is here; a website's own name for this machine gets nothing at all.
    let (code, open, body) = status(ureq::get(&format!("{port}/health")).call());
    assert_eq!((code, open), (200, None));
    assert!(!body.contains("pairing") && !body.contains("synced"), "{body}");
    assert_eq!(status(ureq::get(&format!("{port}/health")).set("Host", "evil.example").call()).0, 403);

    // Files outside web/, even for the app.
    for path in ["/web/..%5Cjasktv-core-state.json", "/web/%2e%2e/jasktv-core-state.json", "/web/C:%5CWindows%5Cwin.ini",
        "/web/..%2Fjasktv-core-state.json"] {
        let (code, _, body) = status(ureq::get(&format!("{app}{path}")).call());
        assert_eq!(code, 404, "{path}");
        assert!(!body.contains("access_secret"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
