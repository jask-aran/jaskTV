use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jasktv-plus-{tag}-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn core_at(dir: &Path) -> Arc<Core> {
    let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
    let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
    let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
    let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
    let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
    let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
    let images = Arc::new(crate::images::Images::new(dir.join("images"), 0));
    let meta = Arc::new(crate::meta::Meta::new(dir.join("meta")));
    let anime = crate::anime::Anime::nobody(&dir.join("anime"));
    let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
    let search = crate::search::Search::new(crate::Config::default(), services.clone());
    let api = crate::api::Api::new(dir.join("api"));
    Arc::new(Core {
        account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: Vec::new(),
        shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
        services, lan, tv: Default::default(), images, meta, anime, library: None, media: None, api,
    })
}

fn json_body(v: Value) -> Vec<u8> {
    serde_json::to_vec(&v).unwrap()
}

#[test]
fn addons_and_debrid_routes_answer_without_ever_returning_a_key() {
    let dir = temp_dir("routes");
    let core = core_at(&dir);
    let empty = HashMap::new();

    let (code, v) = core.api.handle(&core, &["addons"], &empty, None).unwrap();
    assert_eq!(code, 200);
    assert!(v["addons"].is_array() && v["largestGb"].is_number(), "{v}");
    assert_eq!(v["catalogs"], json!([]));
    assert!(!v.to_string().contains("manifestUrl"));

    let body = json_body(json!({}));
    let (code, v) = core.api.handle(&core, &["addons", "rows"], &empty, Some(&body[..])).unwrap();
    assert_eq!((code, v["error"].as_str()), (400, Some("Choose an add-on.")), "{v}");

    let (code, v) = core.api.handle(&core, &["debrid"], &empty, None).unwrap();
    assert_eq!((code, v["active"].as_str()), (200, None));
    let services: Vec<&str> = v["services"].as_array().unwrap().iter().filter_map(|s| s["service"].as_str()).collect();
    assert_eq!(services, ["torbox", "premiumize", "realdebrid"]);
    assert!(v["services"].as_array().unwrap().iter().all(|s| s["set"] == false));
    assert!(!v.to_string().contains("key"));

    // An empty key is refused before any provider is asked; a bad service and a secret-looking key never come back.
    let bad = json_body(json!({ "service": "torbox", "key": "" }));
    let (code, v) = core.api.handle(&core, &["debrid", "set"], &empty, Some(&bad[..])).unwrap();
    assert_eq!((code, v["error"].as_str()), (400, Some("Paste the key first.")), "{v}");
    let secret = "NOT-A-REAL-DEBRID-KEY";
    let bad = json_body(json!({ "service": "other", "key": secret }));
    let (code, v) = core.api.handle(&core, &["debrid", "set"], &empty, Some(&bad[..])).unwrap();
    assert_eq!(code, 400);
    assert!(v["error"].as_str().is_some_and(|e| !e.contains(secret) && !e.is_empty()), "{v}");
    let (code, v) = core.api.handle(&core, &["debrid"], &empty, None).unwrap();
    assert_eq!((code, v["active"].as_str()), (200, None), "nothing was saved");
    assert!(!v.to_string().contains(secret));

    let body = json_body(json!({ "service": "torbox" }));
    let (code, v) = core.api.handle(&core, &["debrid", "remove"], &empty, Some(&body[..])).unwrap();
    assert_eq!((code, v["active"].as_str()), (200, None));

    let (code, v) = core.api.plus_routes(&core, &["debrid", "bogus"], &empty, None).unwrap();
    assert_eq!((code, v["error"].as_str()), (404, Some("no such API")));
    let (code, v) = core.api.plus_routes(&core, &["import", "bogus"], &empty, None).unwrap();
    assert_eq!((code, v["error"].as_str()), (404, Some("no such API")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn home_and_sources_with_nothing_installed_keep_their_shapes_and_ask_nothing() {
    let dir = temp_dir("nothing");
    let core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    let empty = HashMap::new();

    let (code, v) = core.api.handle(&core, &["home", "movies"], &empty, None).unwrap();
    assert_eq!(code, 200);
    assert!(v["shelves"].is_array() && v["featured"].is_array() && v["all"].is_array() && v["owned"].is_array(), "{v}");
    assert!(v["shelves"].as_array().unwrap().iter().all(|s| !s["id"].as_str().unwrap_or("").starts_with("addon:")), "{v}");

    let q = HashMap::from([("torrents".to_string(), "1".to_string()), ("addons".to_string(), "1".to_string())]);
    let (code, v) = core.api.handle(&core, &["sources", "movie", "1"], &q, None).unwrap();
    assert_eq!(code, 200);
    assert_eq!(v["sources"], json!([]));
    assert_eq!((v["torrents"].as_str(), v["addons"].as_str()), (Some("off"), Some("off")), "{v}");
    assert!(v["silentAddons"].as_array().is_some_and(Vec::is_empty));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_local_id_gets_its_page_season_and_sources_without_a_tmdb_key() {
    let dir = temp_dir("local");
    let core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    let movie = core.api.titles.put(false, "custom:film", json!({ "id": "custom:film", "type": "movie", "name": "Off-grid Film", "description": "Known here." })).unwrap();
    let show = core.api.titles.put(true, "custom:show", json!({ "id": "custom:show", "type": "series", "name": "Off-grid Show",
        "videos": [
            { "season": 1, "episode": 2, "name": "Second", "overview": "After." },
            { "season": 1, "episode": 1, "name": "First" },
            { "season": 2, "episode": 1, "name": "Elsewhere" }
        ] })).unwrap();
    let empty = HashMap::new();

    let (code, v) = core.api.handle(&core, &["title", "movie", &movie.to_string()], &empty, None).unwrap();
    assert_eq!(code, 200);
    assert_eq!((v["card"]["tmdb"].as_i64(), v["card"]["title"].as_str()), (Some(movie), Some("Off-grid Film")));
    assert_eq!((v["details"]["title"].as_str(), v["details"]["overview"].as_str()), (Some("Off-grid Film"), Some("Known here.")));
    assert_eq!(v["details"]["imdb"], json!("custom:film"), "the external id is offered to add-ons under its own name");

    let (code, v) = core.api.handle(&core, &["title", "show", &show.to_string()], &empty, None).unwrap();
    assert_eq!(code, 200);
    let episodes = v["episodes"].as_array().unwrap();
    assert_eq!(episodes.len(), 3, "{v}");
    assert_eq!((episodes[0]["season"].as_i64(), episodes[0]["episode"].as_i64(), episodes[0]["label"].as_str()), (Some(1), Some(1), Some("S1 E1")));
    assert!(episodes.iter().all(|e| e["mediaKey"].as_str().is_some_and(|k| k.starts_with("add|") && k.contains(&format!("show:{show}:")))), "{v}");

    let (code, v) = core.api.handle(&core, &["season", &show.to_string(), "1"], &empty, None).unwrap();
    assert_eq!(code, 200);
    let listed: Vec<&str> = v.as_array().unwrap().iter().filter_map(|e| e["name"].as_str()).collect();
    assert_eq!(listed, ["First", "Second"]);

    let (code, v) = core.api.handle(&core, &["sources", "movie", &movie.to_string()], &empty, None).unwrap();
    assert_eq!(code, 200);
    assert_eq!(v["sources"], json!([]));
    assert_eq!(v["addons"].as_str(), Some("off"), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn imported_progress_and_saved_marks_join_library_and_unsaving_removes_the_watchlist_card() {
    let dir = temp_dir("xp");
    let core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    let local = core.api.titles.put(false, "ttimport", json!({ "id": "ttimport", "type": "movie", "name": "Brought Over" })).unwrap();
    let row = ext_titles::ImportedRow { show: false, item: "ttimport".into(), at: None, p: 60_000, d: 120_000, t: 4_000_000_000_000,
        saved: true, watched: false, meta: json!({ "id": "ttimport", "type": "movie", "name": "Brought Over" }) };
    core.api.titles.remember(&core, row).unwrap();

    let library = |core: &Arc<Core>| -> Value {
        let mut v = Value::Null;
        for _ in 0..2 { v = core.api.handle(core, &["library"], &HashMap::new(), None).unwrap().1; }
        v
    };
    let v = library(&core);
    assert!(v["watching"].as_array().unwrap().iter().any(|r| r["card"]["tmdb"].as_i64() == Some(local)), "progress row: {v}");
    assert!(v["watchlist"].as_array().unwrap().iter().any(|c| c["tmdb"].as_i64() == Some(local) && c["title"] == "Brought Over"), "saved card: {v}");

    let body = json_body(json!({ "tmdb": local, "show": false, "saved": false }));
    let (code, v) = core.api.handle(&core, &["watchlist"], &HashMap::new(), Some(&body[..])).unwrap();
    assert_eq!(code, 200, "{v}");
    assert!(v["watchlist"].as_array().unwrap().iter().all(|c| c["tmdb"].as_i64() != Some(local)), "{v}");
    let v = library(&core);
    assert!(v["watchlist"].as_array().unwrap().iter().all(|c| c["tmdb"].as_i64() != Some(local)), "{v}");
    assert!(v["watching"].as_array().unwrap().iter().any(|r| r["card"]["tmdb"].as_i64() == Some(local)), "progress stays: {v}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_file_preview_apply_retry_and_cancel_work_over_http_routes() {
    let dir = temp_dir("import");
    let core = core_at(&dir);
    let backup = |name: &str| json!({ "format": "nuvio-backup", "version": 1, "profiles": [{ "profile": { "profile_index": 1, "name": name },
        "data": {
            "addons": [],
            "progress": [{ "content_id": "tt0111161", "content_type": "movie", "position": 120000, "duration": 600000, "last_watched": 1700000000000i64 }],
            "watched": [{ "content_id": "tt0068646", "content_type": "movie", "title": "Seen", "watched_at": 1700000001000i64 }],
            "library": [{ "content_id": "tt0903747", "content_type": "series", "name": "Saved Show", "added_at": 1700000002000i64 }],
            "credentials": [{ "provider": "realdebrid", "credential_json": "SECRET-CREDENTIAL-VALUE" }]
        } }] }).to_string().into_bytes();
    let q = HashMap::from([("source".to_string(), "nuvio".to_string())]);
    let bytes = backup("Sam");
    let (code, preview) = core.api.handle(&core, &["import", "file"], &q, Some(&bytes[..])).unwrap();
    assert_eq!(code, 200, "{preview}");
    assert_eq!((preview["source"].as_str(), preview["apply"].as_bool()), (Some("nuvio"), Some(true)));
    assert!(preview["expires"].as_i64().is_some_and(|t| t > now_ms()), "{preview}");
    assert_eq!(preview["summary"], json!({ "addons": 0, "playlists": 0, "saved": 1, "watched": 1, "progress": 1, "secrets": 0, "skipped": 1 }));
    let preview_text = preview.to_string();
    assert!(!preview_text.contains("SECRET-CREDENTIAL-VALUE") && !preview_text.contains("realdebrid"), "{preview_text}");
    let plan = preview["plan"].as_str().unwrap().to_string();

    let body = json_body(json!({ "plan": plan }));
    let (code, report) = core.api.handle(&core, &["import", "apply"], &HashMap::new(), Some(&body[..])).unwrap();
    assert_eq!(code, 200, "{report}");
    assert_eq!(report["added"], json!({ "addons": 0, "playlists": 0, "saved": 1, "watched": 1, "progress": 1, "secrets": 0 }), "{report}");
    assert_eq!((report["unchanged"].as_u64(), report["failed"].as_array().map(Vec::len)), (Some(0), Some(0)));
    assert!(!report.to_string().contains("SECRET-CREDENTIAL-VALUE"));

    let (code, again) = core.api.handle(&core, &["import", "apply"], &HashMap::new(), Some(&body[..])).unwrap();
    assert_eq!(code, 200, "{again}");
    assert_eq!(again["added"], json!({ "addons": 0, "playlists": 0, "saved": 0, "watched": 0, "progress": 0, "secrets": 0 }), "a retry changes nothing: {again}");
    assert_eq!(again["unchanged"].as_u64(), Some(3), "{again}");

    let (code, second) = core.api.handle(&core, &["import", "file"], &q, Some(&backup("Alex")[..])).unwrap();
    assert_eq!(code, 200);
    let plan2 = second["plan"].as_str().unwrap().to_string();
    let body2 = json_body(json!({ "plan": plan2 }));
    let (code, v) = core.api.handle(&core, &["import", "cancel"], &HashMap::new(), Some(&body2[..])).unwrap();
    assert_eq!((code, v["ok"].as_bool()), (200, Some(true)));
    let (code, v) = core.api.handle(&core, &["import", "apply"], &HashMap::new(), Some(&body2[..])).unwrap();
    assert_eq!(code, 400);
    assert!(v["error"].as_str().is_some_and(|e| e.contains("Preview it again")), "{v}");

    let tq = HashMap::from([("source".to_string(), "tivimate".to_string())]);
    let (code, v) = core.api.handle(&core, &["import", "file"], &tq, Some(&b"PK\x03\x04not-a-backup"[..])).unwrap();
    assert_eq!((code, v["error"].as_str()), (400, Some("TiviMate encrypted backups can't be read; export an M3U or Xtream login instead")));

    let (code, v) = core.api.handle(&core, &["import", "preview"], &HashMap::new(), Some(&b"{}"[..])).unwrap();
    assert_eq!((code, v["error"].as_str()), (400, Some("Choose something to import.")));
    let (code, v) = core.api.handle(&core, &["import", "apply"], &HashMap::new(), Some(&b"{}"[..])).unwrap();
    assert_eq!((code, v["error"].as_str()), (400, Some("Expected {plan}.")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn enabled_addon_rows_join_home_and_its_settings_never_show_the_address() {
    let dir = temp_dir("catalog");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    std::thread::spawn(move || for r in server.incoming_requests() {
        let url = r.url().to_string();
        let body = if url.starts_with("/manifest.json") {
            json!({ "id": "cat", "name": "Cat", "resources": ["catalog"], "types": ["movie"],
                "catalogs": [{ "type": "movie", "id": "top", "name": "Top" }] }).to_string()
        } else if url.starts_with("/catalog/movie/top.json") {
            json!({ "metas": [{ "id": "tt77", "type": "movie", "name": "Cat Film", "poster": "https://img.example/p.jpg" }] }).to_string()
        } else {
            let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
            continue;
        };
        let _ = r.respond(tiny_http::Response::from_string(body));
    });
    let manifest = format!("{base}/manifest.json?key=SECRET-ADDON-KEY");
    let core = core_at(&dir);
    core.link.put_and_share("st", "stremioAddons", json!([{ "manifestUrl": manifest, "name": "Cat" }]), |_| {}).unwrap();
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));

    let (code, v) = core.api.handle(&core, &["home", "movies"], &HashMap::new(), None).unwrap();
    assert_eq!(code, 200);
    let row = v["shelves"].as_array().unwrap().iter().find(|s| s["id"].as_str().is_some_and(|id| id.starts_with("addon:"))).cloned().expect("the add-on row is in Home");
    assert_eq!((row["title"].as_str(), row["style"].as_str()), (Some("Cat · Top"), Some("posters")));
    assert_eq!((row["items"][0]["title"].as_str(), row["items"][0]["tmdb"].as_i64()), (Some("Cat Film"), Some(ext_titles::local_id(false, "tt77"))));
    let home_text = v.to_string();
    assert!(!home_text.contains("SECRET-ADDON-KEY") && !home_text.contains("manifest.json"), "{home_text}");

    let (code, v) = core.api.handle(&core, &["addons"], &HashMap::new(), None).unwrap();
    assert_eq!(code, 200);
    let addons_text = v.to_string();
    assert!(!addons_text.contains("SECRET-ADDON-KEY") && !addons_text.contains("manifest.json"), "{addons_text}");
    assert_eq!((v["addons"][0]["name"].as_str(), v["catalogs"][0]["name"].as_str(), v["catalogs"][0]["on"].as_bool()), (Some("Cat"), Some("Top"), Some(true)));
    let addon_id = v["catalogs"][0]["addon"].as_str().unwrap().to_string();

    let body = json_body(json!({ "addon": addon_id, "kind": "movie", "catalog": "top", "on": false }));
    let (code, v) = core.api.handle(&core, &["addons", "rows"], &HashMap::new(), Some(&body[..])).unwrap();
    assert_eq!((code, v["catalogs"][0]["on"].as_bool()), (200, Some(false)), "{v}");
    let (code, v) = core.api.handle(&core, &["home", "movies"], &HashMap::new(), None).unwrap();
    assert_eq!(code, 200);
    assert!(v["shelves"].as_array().unwrap().iter().all(|s| !s["id"].as_str().unwrap_or("").starts_with("addon:")), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn subtitle_offers_and_fetch_work_through_addons_and_keep_urls_in_core() {
    let dir = temp_dir("subs");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let base2 = base.clone();
    std::thread::spawn(move || for r in server.incoming_requests() {
        let url = r.url().to_string();
        let body = if url.starts_with("/manifest.json") {
            json!({ "id": "subs", "name": "Subs", "resources": ["subtitles"], "types": ["movie"], "idPrefixes": ["tt"] }).to_string()
        } else if url.starts_with("/subtitles/movie/tt42") {
            json!({ "subtitles": [{ "id": "one", "url": format!("{base2}/sub.srt"), "lang": "eng", "label": "Hello" }] }).to_string()
        } else if url.starts_with("/sub.srt") {
            "1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\n".to_string()
        } else {
            let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
            continue;
        };
        let _ = r.respond(tiny_http::Response::from_string(body));
    });
    let core = core_at(&dir);
    let local = core.api.titles.put(false, "tt42", json!({ "id": "tt42", "type": "movie", "name": "Film" })).unwrap();
    let key = format!("add|some|movie:{local}|0.abc.def");
    let q = HashMap::from([("k".to_string(), key.clone())]);

    let (code, v) = core.api.handle(&core, &["subtitles", "addons"], &q, None).unwrap();
    assert_eq!((code, v), (200, json!({ "offers": [], "silent": [] })), "no add-ons means no manifest or subtitle request");

    core.link.put_and_share("st", "stremioAddons", json!([{ "manifestUrl": format!("{base}/manifest.json"), "name": "Subs" }]), |_| {}).unwrap();
    let (code, v) = core.api.handle(&core, &["subtitles", "addons"], &q, None).unwrap();
    assert_eq!(code, 200, "{v}");
    let offers = v["offers"].as_array().unwrap();
    assert_eq!(offers.len(), 1, "{v}");
    assert_eq!((offers[0]["language"].as_str(), offers[0]["name"].as_str(), offers[0]["addon"].as_str()), (Some("en"), Some("Hello"), Some("Subs")));
    let text = v.to_string();
    assert!(!text.contains("sub.srt") && !text.contains("127.0.0.1") && !text.contains("http"), "offers leak a URL: {text}");
    let offer = offers[0]["id"].as_str().unwrap().to_string();

    let body = json_body(json!({ "k": key, "offer": offer }));
    let (code, v) = core.api.handle(&core, &["subtitles", "addons", "get"], &HashMap::new(), Some(&body[..])).unwrap();
    assert_eq!(code, 200, "{v}");
    let track = &v["track"];
    assert_eq!((track["meta"]["language"].as_str(), track["meta"]["name"].as_str()), (Some("en"), Some("Hello")));
    let cues = track["cues"].as_array().unwrap();
    assert_eq!(cues.len(), 1, "{v}");
    assert_eq!((cues[0][0].as_f64(), cues[0][1].as_f64()), (Some(1.0), Some(2.5)));
    assert!(cues[0][2].as_str().is_some_and(|c| c.ends_with("Hello")), "{v}");

    let (code, v) = core.api.handle(&core, &["subtitles", "addons", "get"], &HashMap::new(), Some(&b"{}"[..])).unwrap();
    assert_eq!((code, v["error"].as_str()), (400, Some("Expected {k, offer}.")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_nuvio_series_progress_takes_its_name_from_the_same_titles_library_row() {
    let dir = temp_dir("nuvio-name");
    let core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    let bytes = json!({ "format": "nuvio-backup", "version": 1, "profiles": [{ "profile": { "profile_index": 1, "name": "Sam" },
        "data": {
            "progress": [{ "content_id": "tt0903747", "content_type": "series", "season": 1, "episode": 1,
                "position": 120000, "duration": 600000, "last_watched": 1700000000000i64 }],
            "library": [{ "content_id": "tt0903747", "content_type": "series", "name": "Saved Show", "added_at": 1700000001000i64 }]
        } }] }).to_string().into_bytes();
    let q = HashMap::from([
        ("source".to_string(), "nuvio".to_string()),
        ("targets".to_string(), json!({ "profiles": { "sam": "main" } }).to_string()),
    ]);
    let (code, preview) = core.api.handle(&core, &["import", "file"], &q, Some(&bytes[..])).unwrap();
    assert_eq!(code, 200, "{preview}");
    let plan = preview["plan"].as_str().unwrap().to_string();
    let body = json_body(json!({ "plan": plan }));
    let (code, report) = core.api.handle(&core, &["import", "apply"], &HashMap::new(), Some(&body[..])).unwrap();
    assert_eq!(code, 200, "{report}");
    assert_eq!((report["added"]["saved"].as_u64(), report["added"]["progress"].as_u64()), (Some(1), Some(1)));
    assert_eq!(report["failed"], json!([]), "{report}");
    let stored = core.link.shared("xp", "p:main|ext|series|tt0903747|1:1").expect("the episode row is stored");
    assert_eq!(stored["meta"]["name"].as_str(), Some("Saved Show"), "the progress row borrows the library row's name");
    let rows = core.api.titles.imported(&core, true);
    assert!(rows.iter().any(|r| r["card"]["title"] == "Saved Show"), "{rows:?}");
    // The newer library save carries no place, so the older S1E1 progress still shows in Continue watching.
    let local = ext_titles::local_id(true, "tt0903747");
    let (code, lib) = core.api.handle(&core, &["library"], &HashMap::new(), None).unwrap();
    assert_eq!(code, 200, "{lib}");
    let row = lib["watching"].as_array().unwrap().iter()
        .find(|r| r["card"]["tmdb"].as_i64() == Some(local)).expect("the show with its place is in Continue watching");
    assert_eq!((row["season"].as_i64(), row["episode"].as_i64(), row["p"].as_i64()), (Some(1), Some(1), Some(120000)), "{row}");
    assert_eq!(row["detail"].as_str(), Some("S1 E1"), "{row}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_saved_watched_imported_title_keeps_its_completed_activity_on_the_watchlist() {
    let dir = temp_dir("watched-saved");
    let core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    let item = "ttwatchedsaved";
    let local = core.api.titles.put(false, item, json!({ "id": item, "type": "movie", "name": "Watched Saved" })).unwrap();
    let row = ext_titles::ImportedRow { show: false, item: item.into(), at: None, p: 0, d: 0, t: 4_000_000_000_000,
        saved: true, watched: true, meta: json!({ "id": item, "type": "movie", "name": "Watched Saved" }) };
    core.api.titles.remember(&core, row).unwrap();
    let (code, lib) = core.api.handle(&core, &["library"], &HashMap::new(), None).unwrap();
    assert_eq!(code, 200, "{lib}");
    assert!(lib["watching"].as_array().unwrap().iter().all(|r| r["card"]["tmdb"].as_i64() != Some(local)),
        "a completed title is not Continue watching: {lib}");
    let card = lib["watchlist"].as_array().unwrap().iter()
        .find(|c| c["tmdb"].as_i64() == Some(local)).expect("the saved title is on the watchlist");
    assert_eq!(card["activity"]["completed"].as_bool(), Some(true), "{card}");
    assert_eq!(card["activity"]["state"].as_str(), Some("watched"), "{card}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_saved_only_imported_title_stays_out_of_continue_watching_and_on_the_watchlist() {
    let dir = temp_dir("saved-only");
    let core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    let local = core.api.titles.put(false, "ttsavedonly", json!({ "id": "ttsavedonly", "type": "movie", "name": "Only Saved" })).unwrap();
    let row = ext_titles::ImportedRow { show: false, item: "ttsavedonly".into(), at: None, p: 0, d: 0, t: 4_000_000_000_000,
        saved: true, watched: false, meta: json!({ "id": "ttsavedonly", "type": "movie", "name": "Only Saved" }) };
    core.api.titles.remember(&core, row).unwrap();
    let (code, v) = core.api.handle(&core, &["library"], &HashMap::new(), None).unwrap();
    assert_eq!(code, 200, "{v}");
    assert!(v["watching"].as_array().unwrap().iter().all(|r| r["card"]["tmdb"].as_i64() != Some(local)), "saved only is not continue watching: {v}");
    assert!(v["watchlist"].as_array().unwrap().iter().any(|c| c["tmdb"].as_i64() == Some(local)), "it stays on the watchlist: {v}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_newer_imported_place_joins_continue_watching_ahead_of_older_positions_past_the_cap() {
    let dir = temp_dir("cap");
    let core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    for i in 0..24 {
        let item = format!("ttold{i}");
        let local = core.api.titles.put(false, &item, json!({ "id": item, "type": "movie", "name": format!("Old {i}") })).unwrap();
        let key = format!("add|some|movie:{local}|p{i}");
        core.link.remember_position(&format!("main|{key}"), json!({ "p": 50_000, "d": 100_000, "t": 1_000_000_000_000i64 + i }));
    }
    let fresh = "ttfreshplace";
    let local = core.api.titles.put(false, fresh, json!({ "id": fresh, "type": "movie", "name": "Fresh Place" })).unwrap();
    let row = ext_titles::ImportedRow { show: false, item: fresh.into(), at: None, p: 60_000, d: 120_000, t: 2_000_000_000_000,
        saved: false, watched: false, meta: json!({ "id": fresh, "type": "movie", "name": "Fresh Place" }) };
    core.api.titles.remember(&core, row).unwrap();
    let (code, v) = core.api.handle(&core, &["watching"], &HashMap::new(), None).unwrap();
    assert_eq!(code, 200, "{v}");
    let rows = v.as_array().expect("watching is a list");
    assert_eq!(rows.len(), 24, "the cap still holds: {v}");
    assert_eq!(rows[0]["card"]["tmdb"].as_i64(), Some(local), "the newer imported place comes first: {v}");
    assert!(rows.iter().any(|r| r["card"]["tmdb"].as_i64() == Some(local)), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn imported_films_and_series_without_an_episode_never_show_season_zero() {
    let dir = temp_dir("no-season-zero");
    let core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    core.link.put_record("xp", "p:main|ext|movie|ttlegacy|0:0", json!({
        "p": 60_000, "d": 120_000, "t": 5_000, "saved": true, "watched": false,
        "meta": { "id": "ttlegacy", "type": "movie", "name": "Legacy Film" }
    })).unwrap();
    let legacy = core.api.titles.imported(&core, false);
    let legacy = legacy.iter().find(|r| r["tmdb"].as_i64() == Some(ext_titles::local_id(false, "ttlegacy"))).expect("legacy row");
    assert_eq!((legacy["season"].as_i64(), legacy["episode"].as_i64(), legacy["detail"].as_str()), (None, None, None), "{legacy}");

    let bytes = json!({ "format": "nuvio-backup", "version": 1, "profiles": [{ "profile": { "profile_index": 1, "name": "Sam" },
        "data": {
            "progress": [{ "content_id": "ttfilm", "content_type": "movie", "position": 120000, "duration": 600000, "last_watched": 1700000000000i64 }],
            "library": [{ "content_id": "ttshow", "content_type": "series", "name": "Whole Show", "added_at": 1700000001000i64 }]
        } }] }).to_string().into_bytes();
    let q = HashMap::from([
        ("source".to_string(), "nuvio".to_string()),
        ("targets".to_string(), json!({ "profiles": { "sam": "main" } }).to_string()),
    ]);
    let (code, preview) = core.api.handle(&core, &["import", "file"], &q, Some(&bytes[..])).unwrap();
    assert_eq!(code, 200, "{preview}");
    let plan = preview["plan"].as_str().unwrap().to_string();
    let body = json_body(json!({ "plan": plan }));
    let (code, report) = core.api.handle(&core, &["import", "apply"], &HashMap::new(), Some(&body[..])).unwrap();
    assert_eq!(code, 200, "{report}");
    assert_eq!(report["failed"], json!([]), "{report}");
    assert!(core.link.shared("xp", "p:main|ext|movie|ttfilm|").is_some(), "a film is stored without an episode suffix");
    assert!(core.link.shared("xp", "p:main|ext|series|ttshow|").is_some(), "a whole series is stored without an episode suffix");
    assert!(core.link.shared("xp", "p:main|ext|movie|ttfilm|0:0").is_none());
    assert!(core.link.shared("xp", "p:main|ext|series|ttshow|0:0").is_none());
    let films = core.api.titles.imported(&core, false);
    let film = films.iter().find(|r| r["tmdb"].as_i64() == Some(ext_titles::local_id(false, "ttfilm"))).expect("imported film");
    assert_eq!((film["season"].as_i64(), film["episode"].as_i64(), film["detail"].as_str()), (None, None, None), "{film}");
    let shows = core.api.titles.imported(&core, true);
    let show = shows.iter().find(|r| r["tmdb"].as_i64() == Some(ext_titles::local_id(true, "ttshow"))).expect("imported series");
    assert_eq!((show["season"].as_i64(), show["episode"].as_i64(), show["detail"].as_str()), (None, None, None), "{show}");

    let (code, lib) = core.api.handle(&core, &["library"], &HashMap::new(), None).unwrap();
    assert_eq!(code, 200, "{lib}");
    let watching = lib["watching"].as_array().unwrap().iter()
        .find(|r| r["card"]["tmdb"].as_i64() == Some(ext_titles::local_id(false, "ttfilm"))).expect("film in continue watching");
    assert_eq!((watching["season"].as_i64(), watching["episode"].as_i64(), watching["detail"].as_str()), (None, None, None), "{watching}");
    let card = lib["watchlist"].as_array().unwrap().iter()
        .find(|c| c["tmdb"].as_i64() == Some(ext_titles::local_id(true, "ttshow"))).expect("series on the watchlist");
    assert_ne!(card["activity"]["detail"].as_str(), Some("S0 E0"), "{card}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_playing_probe_of_a_torrent_asks_the_debrid_service_before_the_local_engine() {
    let dir = temp_dir("probe-debrid");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        use std::io::Read as _;
        for mut r in server.incoming_requests() {
            let method = r.method().to_string();
            let url = r.url().to_string();
            let path = url.split('?').next().unwrap_or(&url).to_string();
            let mut sink = String::new();
            let _ = r.as_reader().read_to_string(&mut sink);
            log.lock().unwrap().push((method.clone(), path.clone()));
            let (code, body) = match (method.as_str(), path.as_str()) {
                ("POST", "/torrents/addMagnet") => (201, json!({ "id": "rd1" })),
                ("GET", "/torrents/info/rd1") => (200, json!({ "status": "downloading",
                    "files": [{ "id": 4, "path": "Film.mkv", "bytes": 100, "selected": 0 }] })),
                ("DELETE", "/torrents/delete/rd1") => (204, Value::Null),
                _ => (404, json!({ "error": "no" })),
            };
            let bytes = if code == 204 { Vec::new() } else { body.to_string().into_bytes() };
            let _ = r.respond(tiny_http::Response::from_data(bytes).with_status_code(code));
        }
    });
    let mut core = core_at(&dir);
    *core.api.index.write().unwrap() = Some(Arc::new(catalogue::Made::new(vec![]).index()));
    core.link.put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-secret" }), |_| {}).unwrap();
    {
        let core_mut = Arc::get_mut(&mut core).expect("the test owns the only core");
        let api_mut = Arc::get_mut(&mut core_mut.api).expect("the test owns the only api");
        api_mut.debrid = debrid::Debrid::at(&base);
    }
    let hash = "a".repeat(40);
    let key = format!("tor|movie:77|{hash}");
    let q = HashMap::from([("k".to_string(), key), ("play".to_string(), "1".to_string())]);
    let (code, v) = core.api.handle(&core, &["probe"], &q, None).unwrap();
    assert_eq!(code, 404, "{v}");
    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|(m, p)| m.as_str() == "POST" && p.as_str() == "/torrents/addMagnet"), "the play probe asks the provider: {seen:?}");
    assert!(seen.iter().any(|(m, p)| m.as_str() == "GET" && p.as_str() == "/torrents/info/rd1"), "the play probe follows the torrent: {seen:?}");
    assert!(seen.iter().any(|(m, p)| m.as_str() == "DELETE" && p.as_str() == "/torrents/delete/rd1"), "a torrent not ready is deleted: {seen:?}");
    assert!(!seen.iter().any(|(_, p)| p.starts_with("/stream/")), "the local engine is not asked before the provider answers: {seen:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
