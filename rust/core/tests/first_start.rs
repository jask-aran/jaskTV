//! An app opened for the first time, and its first playlist: the app's own core on an empty folder, with a made-up playlist
//! on this machine. A process of its own, as a core is one to a process. Nothing leaves the machine.
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Two countries' channels, some films and shows.
fn playlist() -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let url = request.url().to_string();
            let named = |n: i64, id: &str, what: &str| json!({ id: n, "name": format!("{what} {n} (2020)"), "category_id": "1", "added": "1700000000", "last_modified": "1700000000", "container_extension": "mkv" });
            let body = if url.contains("get_live_categories") { json!([{ "category_id": "1", "category_name": "UK| NEWS" }, { "category_id": "2", "category_name": "AU| NEWS" }]) }
                else if url.contains("get_live_streams") { json!([{ "stream_id": 1, "name": "UK: BBC News HD", "category_id": "1" }, { "stream_id": 2, "name": "AU: ABC News HD", "category_id": "2" }]) }
                else if url.contains("_categories") { json!([{ "category_id": "1", "category_name": "Everything" }]) }
                else if url.contains("get_vod_streams") { (1..=30).map(|n| named(n, "stream_id", "Film")).collect() }
                else if url.contains("get_series") { (1..=30).map(|n| named(n, "series_id", "Show")).collect() }
                else if url.contains("player_api") { json!({ "user_info": { "auth": 1, "status": "Active", "max_connections": "1", "active_cons": "0" } }) }
                else { let _ = request.respond(tiny_http::Response::from_string("").with_status_code(404)); continue };
            let _ = request.respond(tiny_http::Response::from_string(body.to_string()));
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[test]
fn a_first_playlist_is_on_every_page_within_seconds() {
    let dir = std::env::temp_dir().join(format!("jasktv-first-start-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let base = jasktv_core::embedded(dir.clone()).unwrap();
    let ask = |path: &str| -> Value { ureq::get(&format!("{base}{path}")).call().ok().and_then(|r| r.into_json().ok()).unwrap_or_default() };
    let until = |what: &str, most: u64, done: &dyn Fn() -> bool| {
        let from = Instant::now();
        while !done() {
            assert!(from.elapsed() < Duration::from_secs(most), "{what} isn't there after {most} s");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let free = |on: bool| ureq::post(&format!("{base}/api/free")).send_json(json!({ "on": on })).unwrap().into_json::<Value>().unwrap();
    free(false);
    // With no playlist and nothing free the pages say that there is nothing, not that it's on its way, and nothing is fetched for them.
    until("an answer", 20, &|| ask("/api/live/channels")["cards"].is_array() && ask("/api/live/on")["loading"] == false && ask("/api/home/movies")["shelves"].is_array());
    assert_ne!(ask("/api/live/channels")["loading"], true);
    let known = dir.join("cache/api/live/catalogue.json");
    std::thread::sleep(Duration::from_millis(500));
    assert!(!known.is_file(), "the world's channels are fetched only for a playlist's");
    std::fs::create_dir_all(known.parent().unwrap()).unwrap();
    std::fs::write(&known, "[]").unwrap();

    // The free channels are built in: there as soon as they're turned on, and gone once they're turned off.
    if free(true)["channels"].as_array().is_some_and(|c| !c.is_empty()) {
        until("the free channels", 6, &|| ask("/api/live/channels")["cards"].as_array().is_some_and(|c| !c.is_empty()));
    }
    free(false);
    until("a page without them", 6, &|| ask("/api/live/channels")["cards"].as_array().is_some_and(|c| c.is_empty()));

    let added = ureq::post(&format!("{base}/api/playlists/add")).send_json(json!({ "kind": "XTREAM", "name": "Made up", "url": playlist(), "username": "u", "password": "p" })).unwrap();
    assert_eq!(added.status(), 200);
    // The app asks again in minutes when it's told that a page is empty, and in seconds when it's told that it's coming.
    let coming = |path: &str| { let v = ask(path); v["loading"] == true || v["cards"].as_array().is_some_and(|c| !c.is_empty()) };
    until("the channels", 6, &|| {
        assert!(coming("/api/live/channels") && coming("/api/live/tv"), "an open page is told that channels are coming");
        ask("/api/live/channels")["countries"].as_array().is_some_and(|c| c.len() == 2)
    });
    until("the films", 3, &|| ask("/api/home/movies")["catalogueReady"] == true);
    until("the shows", 1, &|| ask("/api/home/shows")["catalogueReady"] == true);
    let _ = std::fs::remove_dir_all(&dir);
}
