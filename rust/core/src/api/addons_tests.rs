use super::*;

fn key(text: &str) -> Key {
    Key::parse(text).expect(text)
}

/// The name of the add-on a manifest describes, when it is one that has something to use.
fn named(manifest: &Value) -> Result<String, String> {
    parse_manifest(manifest).map(|m| m.name)
}

#[test]
fn an_address_is_read_however_it_was_copied() {
    let want = "https://a.example/keys=1|x/manifest.json";
    for given in [want, " https://a.example/keys=1|x/manifest.json\n", "stremio://a.example/keys=1|x/manifest.json", "https://a.example/keys=1|x/configure",
        "https://a.example/keys=1|x/", "https://web.stremio.com/#/addons?addon=https%3A%2F%2Fa.example%2Fkeys%3D1%7Cx%2Fmanifest.json"] {
        assert_eq!(address(given).as_deref(), Ok(want), "{given}");
    }
    assert_eq!(address("https://a.example/manifest.json?token=1").as_deref(), Ok("https://a.example/manifest.json?token=1"));
    for bad in ["", "a.example", "ftp://a.example/manifest.json", "https://", "https://a b/manifest.json"] {
        assert!(address(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_android_apps_list_is_read_and_shows_no_address() {
    let addons = read_list(&json!([{ "manifestUrl": "https://user:pw@a.example/secret/manifest.json", "name": "One" }, { "manifestUrl": "nonsense", "name": "Two" }, { "name": "Three" }]));
    assert_eq!(addons.len(), 1);
    assert_eq!((addons[0].name.as_str(), addons[0].host()), ("One", "a.example"));
    assert!(!addons[0].id.contains("secret") && addons[0].id.len() == 10);
}

#[test]
fn an_addon_is_taken_for_whatever_it_offers() {
    let one = |res: Value| named(&json!({ "id": "x", "name": " Good ", "resources": [res] }));
    for res in [json!("catalog"), json!("meta"), json!("subtitles"), json!("stream"),
        json!({ "name": "catalog", "types": ["movie"] }), json!({ "name": "subtitles", "types": ["series"] })] {
        assert_eq!(one(res.clone()).as_deref(), Ok("Good"), "{res}");
    }
    assert_eq!(named(&json!({ "id": "x", "name": "Good", "resources": ["catalog", "stream"] })).as_deref(), Ok("Good"));
    for none in [json!({ "id": "x", "name": "Lists", "resources": ["addon_catalog"] }), json!({ "id": "x", "name": "Lists", "resources": [] }),
        json!({ "id": "x", "name": "Lists" }), json!({ "id": "x", "name": "Lists", "resources": "catalog" }),
        json!({ "id": "x", "name": "Lists", "resources": { "name": "catalog" } }), json!({ "id": "x", "name": "Lists", "resources": [5] }),
        json!({ "hello": 1 }), Value::Null] {
        assert!(named(&none).is_err(), "{none}");
    }
    let why = named(&json!({ "id": "x", "name": "Lists", "resources": ["catalog_meta"] })).unwrap_err();
    assert!(why.contains("nothing in it to use") && !why.contains("Lists"), "{why}");
}

#[test]
fn a_manifest_is_read_whole_and_stream_answers_are_unchanged() {
    let m = parse_manifest(&json!({
        "id": "x", "name": " Streams ", "types": ["movie", "series"], "idPrefixes": ["tt"],
        "resources": ["catalog", { "name": "stream", "types": ["movie", "series"], "idPrefixes": ["tt"] }],
        "catalogs": [{ "type": "movie", "id": " top ", "name": " Top picks ", "extra": [{ "name": "genre", "options": ["Action"] }] },
            { "type": "", "id": "bad" }, { "type": "series", "id": "" }, "nonsense"]
    })).unwrap();
    assert_eq!(m, Manifest {
        name: "Streams".into(),
        resources: vec![ManifestResource::Short("catalog".into()),
            ManifestResource::Full { name: "stream".into(), types: vec!["movie".into(), "series".into()], prefixes: vec!["tt".into()] }],
        catalogs: vec![Catalog { kind: "movie".into(), id: "top".into(), name: "Top picks".into(),
            extra: vec![json!({ "name": "genre", "options": ["Action"] })] }],
        types: vec!["movie".into(), "series".into()],
        prefixes: vec!["tt".into()],
    });
    assert_eq!(read_streams(&answer("a")).len(), 4, "streams are read as before");
}

fn answer(link: &str) -> Value {
    json!({ "streams": [
        { "name": "[RD+] Some\n4k HDR", "title": "Film.2024.2160p.HDR.mkv\n👤 12 💾 14.5 GB ⚙️ X", "url": format!("https://d.example/{link}/1"), "behaviorHints": { "bingeGroup": "some|4k|hdr", "filename": "Film.2024.2160p.HDR.mkv" } },
        { "name": "[RD download] Some\n4k", "title": "Film.2024.2160p.REMUX.mkv\n💾 60 GB", "url": format!("https://d.example/{link}/2"), "behaviorHints": { "bingeGroup": "some|4k", "filename": "Film.2024.2160p.REMUX.mkv" } },
        { "name": "Some\n1080p", "description": "Film.2024.1080p.mkv", "url": format!("https://d.example/{link}/3"), "behaviorHints": { "bingeGroup": "some|1080p", "filename": "Film.2024.1080p.mkv", "videoSize": 5000 } },
        { "name": "Some\n720p", "title": "Film 720p", "infoHash": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "fileIdx": 1, "sources": ["tracker:udp://t.example:1", "dht:x"] },
        { "name": "Page", "externalUrl": "https://shop.example" }, { "name": "Tube", "ytId": "abc" }, { "name": "File", "url": "file:///etc/passwd" }
    ] })
}

#[test]
fn an_answer_becomes_sources() {
    let s = read_streams(&answer("a"));
    assert_eq!(s.len(), 4, "pages, videos and odd addresses are left out");
    assert_eq!((s[0].version.as_str(), s[0].quality, s[0].seeders, s[0].size), ("4K HDR", 400, Some(12), Some(14_500_000_000)));
    assert!(s[1].waiting && !s[0].waiting);
    assert_eq!((s[2].version.as_str(), s[2].size), ("1080p", Some(5000)));
    assert!(!s[3].plays());
    let magnet = s[3].magnet.as_deref().unwrap();
    assert!(magnet.starts_with("magnet:?xt=urn:btih:aaaa") && magnet.contains("&tr=udp%3A%2F%2Ft.example%3A1") && !magnet.contains("dht"));
    // Two that say the same of themselves still have keys of their own.
    let twins = read_streams(&json!({ "streams": [{ "name": "A", "url": "https://a.example/1" }, { "name": "A", "url": "https://a.example/2" }] }));
    assert_ne!(twins[0].pick, twins[1].pick);
    assert!(read_streams(&Value::Null).is_empty() && read_streams(&json!({ "streams": "no" })).is_empty());
}

#[test]
fn headers_can_not_carry_anything_else() {
    let s = read_streams(&json!({ "streams": [
        { "name": "A", "url": "https://a.example/1.mp4", "behaviorHints": { "proxyHeaders": { "request": { "Referer": "https://a.example", "Host": "evil", "X-Bad": "a\r\nb: c", "Range": "bytes=0-1" } } } },
        { "name": "B", "url": "https://a.example/1.m3u8", "behaviorHints": { "proxyHeaders": { "request": { "Referer": "x" } } } },
        { "name": "C", "url": "https://a.example/1.m3u8?x=1" } ] }));
    assert_eq!(s.iter().map(|s| s.pick.len()).count(), 2, "pieces that need headers can't be played");
    assert_eq!(s[0].headers, [("Referer".to_string(), "https://a.example".to_string())]);
    assert!(s[1].pieces);
}

/// The links a key would try, in order.
fn tries(k: &str, streams: &[Stream], largest: Option<u64>, did: &dyn Fn(&str) -> Option<Did>) -> Vec<String> {
    let found = [(Addon { id: "a".into(), name: "A".into(), base: String::new(), query: String::new(), manifest: String::new(), can: None }, Arc::new(streams.to_vec()))];
    copies(&found, &key(&format!("add|{}", k)), largest, did).iter().map(|c| c.stream.url.clone().unwrap().rsplit('/').next().unwrap().to_string()).collect()
}

#[test]
fn a_key_finds_its_copies_the_nearest_first() {
    let first = read_streams(&answer("a"));
    let later = read_streams(&answer("b"));
    let film = |pick: &str| format!("a|movie:1|{pick}");
    let none = |_: &str| None;
    assert_eq!(tries(&film(&first[2].pick), &later, None, &none), ["3", "1"], "the same file by its new link, then others");
    assert_eq!(tries(&film("4.g."), &later, None, &none), ["1", "3"], "no such version: the same resolution, then less");
    let group = first[2].pick.rsplit_once('.').unwrap().0;
    assert_eq!(tries(&film(&format!("{group}.")), &later, None, &none)[0], "3");
    assert_eq!(tries("any|movie:1|h0", &later, None, &none), ["1", "3"], "the best there is, and never one still to be fetched");
    assert_eq!(tries("any|movie:1|h1080", &later, None, &none), ["3", "1"], "the best this screen shows");
    assert_eq!(tries(&film(&first[1].pick), &later, None, &none)[0], "2", "unless that is the one asked for");
    assert_eq!(tries("any|movie:1|h0", &later, Some(10_000_000_000), &none), ["3", "1"], "one too large comes after those that aren't");
    assert!(tries("any|movie:1|h0", &later[3..], None, &none).is_empty(), "a bare torrent isn't a link");
    let bad = format!("add|a|movie:1|{}", later[0].pick);
    assert_eq!(tries("any|movie:1|h0", &later, None, &|k: &str| (k == bad).then_some(Did::Refused)), ["3"]);
    // Two alike: the one that has played.
    let twins = read_streams(&json!({ "streams": [{ "name": "A 1080p", "url": "https://a.example/1" }, { "name": "A 1080p", "url": "https://a.example/2" }] }));
    let good = format!("add|a|movie:1|{}", twins[1].pick);
    assert_eq!(tries("any|movie:1|h0", &twins, None, &|k: &str| (k == good).then_some(Did::Played)), ["2", "1"]);
}

/// A server of films: "/film" is one, "/moved" leads to it, and the rest are what add-ons send in place of one.
fn films() -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    std::thread::spawn(move || {
        for r in server.incoming_requests() {
            let head = |n: &str, v: &str| tiny_http::Header::from_bytes(n, v).unwrap();
            let bytes = |total: u64| tiny_http::Response::from_string("x").with_status_code(206).with_header(head("Content-Type", "video/mp4")).with_header(head("Content-Range", &format!("bytes 0-0/{total}")));
            let to = |at: &str| tiny_http::Response::from_string("").with_status_code(302).with_header(head("Location", at));
            let url = r.url().to_string();
            let _ = r.respond(match url.as_str() {
                "/film" => bytes(5_000_000_000),
                "/moved" => to("/film"),
                "/removed" => to("videos/failed_infringement_v3.mp4"),
                "/later" => to("/videos/downloading_v3.mp4"),
                "/locked" => to("/videos/failed_access_v3.mp4"),
                "/page" => tiny_http::Response::from_string("<p>no").with_header(head("Content-Type", "text/html")),
                "/gone" => tiny_http::Response::from_string("").with_status_code(404),
                "/round" => to("/round"),
                _ => bytes(150_000),
            });
        }
    });
    base
}

#[test]
fn a_clip_in_place_of_a_film_is_told_from_one() {
    let base = films();
    let at = |path: &str| Stream { url: Some(format!("{base}{path}")), source: base.clone(), ..Default::default() };
    let see = |path: &str| match look(&at(path), Duration::from_secs(5)) {
        Look::Film(at) => at.replace(&base, ""),
        Look::Not(did) => did.word().to_string(),
    };
    let want = [("/film", "/film"), ("/moved", "/film"), ("/removed", "refused"), ("/later", "fetching"), ("/locked", "account"), ("/page", "broken"), ("/gone", "refused"), ("/round", "broken"), ("/what.mp4", "broken")];
    for (path, what) in want {
        assert_eq!(see(path), what, "{path}");
    }
    assert!(matches!(look(&Stream { pieces: true, ..at("/list.m3u8") }, Duration::from_secs(5)), Look::Film(_)), "a list of pieces is small");
    let sized = |size: u64| matches!(look(&Stream { size: Some(size), ..at("/short") }, Duration::from_secs(5)), Look::Film(_));
    assert!(sized(200_000) && !sized(4_000_000_000), "a short is as small as its add-on says, and a clip isn't");
    assert_eq!(redirect("https://a.example/x/y?z", "//b.example/f").as_deref(), Some("https://b.example/f"));
    assert_eq!(redirect("https://a.example/x/y?z", "f.mp4").as_deref(), Some("https://a.example/x/f.mp4"));
    assert!(redirect("https://a.example/x", "file:///etc/passwd").is_none());
}

#[test]
fn a_copy_that_will_not_play_gives_way_to_the_next() {
    let addon = |n: &str| Addon::new(&format!("https://{n}.example/manifest.json"), n).unwrap();
    let one = addon("one");
    let title = key("add|any|movie:7|h0");
    let streams = read_streams(&json!({ "streams": [
        { "name": "A 4k", "title": "F.2160p.a.mkv", "url": "https://x/1" }, { "name": "A 4k", "title": "F.2160p.b.mkv", "url": "https://x/2" },
        { "name": "A 1080p", "title": "F.1080p.mkv", "url": "https://x/3" }, { "name": "[RD download] A 4k", "title": "F.2160p.c.mkv", "url": "https://x/4" }] }));
    let addons = Addons::default();
    let hold = |a: &Addons| { a.kept.lock().unwrap().insert(format!("{}|false|7|None", one.id), (Instant::now(), Some(Arc::new(streams.clone())))); };
    hold(&addons);
    let seen = Mutex::new(Vec::new());
    // The first is refused, the second a clip only the player can tell, the third fine.
    let look = |s: &Stream, _: Duration| {
        let url = s.url.as_deref().unwrap();
        seen.lock().unwrap().push(url.to_string());
        if url.ends_with('1') { Look::Not(Did::Refused) } else { Look::Film(format!("{url}/film")) }
    };
    let open = |k: &Key| addons.open(|| vec![one.clone()], k, None, true, &|| None, &look).map(|x| x.0);
    assert_eq!(open(&title).as_deref(), Some("https://x/2/film"));
    assert_eq!(open(&title).as_deref(), Some("https://x/2/film"), "asked again at once, it isn't looked at again");
    assert_eq!(*seen.lock().unwrap(), ["https://x/1", "https://x/2"]);
    assert!(addons.opened(&title.text())["note"].is_null(), "another 4K copy needs no words when none was chosen");
    assert_eq!(addons.next(&title.text(), "slow")["again"], true);
    assert_eq!(open(&title).as_deref(), Some("https://x/2/film"), "the player's patience says nothing of it");
    assert_eq!(addons.next(&title.text(), "clip")["again"], true);
    assert_eq!(open(&title).as_deref(), Some("https://x/3/film"));
    assert_eq!(addons.opened(&title.text())["note"], "No 4K copy would play, so this one is 1080p.");
    assert_eq!(addons.next(&title.text(), "failed")["again"], true);
    assert_eq!(open(&title), None, "and what its service hasn't got is never fetched unasked");
    let end = addons.next(&title.text(), "failed");
    assert_eq!((end["again"].as_bool(), end["error"].as_str().unwrap().contains("Choose one in Sources")), (Some(false), true));
    // One chosen by hand says what became of it.
    let chosen = Key { addon: one.id.clone(), pick: streams[0].pick.clone(), ..title.clone() };
    let fresh = Addons::default();
    hold(&fresh);
    assert_eq!(fresh.open(|| vec![one.clone()], &chosen, None, false, &|| None, &look).map(|x| x.0).as_deref(), Some("https://x/2"), "another device gets the add-on's own address");
    let told = fresh.opened(&chosen.text());
    assert_eq!(told["note"], "That copy was removed by its service. This is another 4K copy.");
    assert_eq!(Key::parse(told["copy"].as_str().unwrap()).unwrap().pick, streams[1].pick);
}

#[test]
fn how_copies_did_is_remembered() {
    let dir = std::env::temp_dir().join(format!("jasktv-copies-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let addons = Addons::at(&dir);
    addons.note("add|a|movie:1|4.g.f", Did::Refused);
    addons.note("add|a|movie:1|4.g.p", Did::Played);
    addons.note("add|a|movie:1|4.g.x", Did::Account);
    let again = Addons::at(&dir);
    assert_eq!(["f", "p", "x"].map(|f| again.did(&format!("add|a|movie:1|4.g.{f}"))), [Some(Did::Refused), Some(Did::Played), None]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keys_read_back_and_know_their_version() {
    for text in ["add|ab12|movie:157336|4.aa.bb", "add|any|show:1396:1:3|h2160"] {
        assert_eq!(key(text).text(), text);
    }
    for bad in ["movie|a|1", "add|a|movie:1", "add|a|movie:x|p", "add|a|show:1:2|p", "add|a|movie:1:2|p", "add||movie:1|p", "add|a|movie:0|p", "add|a|movie:1|p|q"] {
        assert!(Key::parse(bad).is_none(), "{bad}");
    }
    let film = "add|a|movie:1|4.g.f";
    assert!(pref_matches(film, film) && !pref_matches(film, "add|a|movie:1|4.g.other") && !pref_matches(film, "movie|a|1"));
    let first = "add|a|show:1:1:1|4.g.f";
    assert!(pref_matches(first, "add|a|show:1:1:2|4.g.other"), "a show's set source is its version");
    assert!(!pref_matches(first, "add|a|show:1:1:1|4.g.other"), "but one file of the episode it was set on");
    assert!(!pref_matches(first, "add|a|show:1:1:2|3.g.f") && !pref_matches(first, "add|b|show:1:1:2|4.g.f"));
}

#[test]
fn a_torrent_goes_on_like_any_other_source() {
    let (film, first) = ("tor|movie:45745|aa11", "tor|show:7:1:1|aa11");
    assert_eq!((key(film).text(), key(first).text()), (film.to_string(), first.to_string()));
    assert!(key(film).torrent() && !key("add|ab|movie:1|4.g.f").torrent());
    // The one after: from the same torrent if it's a season's, and so on from there.
    let next = key(first).follow(1, 2);
    assert_eq!((next.text().as_str(), next.hash()), ("tor|show:7:1:2|after.aa11", ("aa11", true)));
    assert_eq!(next.follow(1, 3).text(), "tor|show:7:1:3|after.aa11");
    assert!(pref_matches(first, &next.text()) && !pref_matches(first, "tor|show:7:1:2|bb22") && !pref_matches(first, "add|ab|show:7:1:2|4.g.f"));
    let season = json!({ "episodes": [{ "episode_number": 1, "air_date": "2020-01-01" }, { "episode_number": 2, "air_date": "2020-01-08" }] });
    let mut positions = serde_json::Map::new();
    positions.insert(first.into(), json!({ "p": 1000, "d": 2000, "t": 5 }));
    let known = positions_of(&positions, true, 7);
    let all = list_episodes(7, &[(1, &season)], &known, Some(&known[&Some((1, 1))].0), SourcePolicy::default(), "2026-12-29");
    assert_eq!((all[0]["position"]["p"].as_i64(), all[0]["origin"].as_str(), all[1]["mediaKey"].as_str()), (Some(1000), Some("torrent"), Some("tor|show:7:1:2|after.aa11")));
    positions.insert(film.into(), json!({ "p": 9, "d": 2000, "t": 5 }));
    let row = film_copy(45745, &positions, None, SourcePolicy::default());
    assert_eq!((row["mediaKey"].as_str(), row["position"]["p"].as_i64(), row["origin"].as_str()), (Some(film), Some(9), Some("torrent")));
}

#[test]
fn episodes_that_were_on_can_be_played_and_go_on_where_they_were() {
    let season = json!({ "episodes": [{ "episode_number": 1, "air_date": "2020-01-01", "name": "One" }, { "episode_number": 2, "air_date": "2020-01-08" },
        { "episode_number": 3, "air_date": "2099-01-01" }, { "episode_number": 4, "air_date": null }] });
    let mut positions = serde_json::Map::new();
    positions.insert("add|a|show:7:1:1|4.g.f".into(), json!({ "p": 1000, "d": 2000, "t": 5 }));
    positions.insert("add|a|show:7:1:1|3.g.f".into(), json!({ "p": 1, "d": 2000, "t": 4 }));
    positions.insert("add|a|show:8:1:2|3.g.f".into(), json!({ "p": 1, "d": 2000, "t": 9 }));
    let known = positions_of(&positions, true, 7);
    let follow = known[&Some((1, 1))].0.clone();
    let list = |follow: Option<&Key>| list_episodes(7, &[(1, &season)], &known, follow, SourcePolicy::default(), "2026-12-27");
    let keys = |v: Vec<Value>| v.iter().map(|e| e["mediaKey"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(keys(list(Some(&follow))), ["add|a|show:7:1:1|4.g.f", "add|a|show:7:1:2|4.g."]);
    assert_eq!(keys(list(None))[1], "add|any|show:7:1:2|h0");
    assert_eq!(list(None)[0]["position"]["p"], 1000);
}

/// A small add-on: its links are new at each request, and it counts them.
fn fake(status: u16) -> (String, Arc<Mutex<Vec<String>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for r in server.incoming_requests() {
            let url = r.url().to_string();
            log.lock().unwrap().push(url.clone());
            let n = log.lock().unwrap().len();
            let body = if url.contains("/manifest.json") {
                json!({ "id": "k", "name": "Good", "resources": ["stream"], "types": ["movie", "series"] }).to_string()
            } else {
                answer(&format!("n{n}")).to_string()
            };
            let _ = r.respond(tiny_http::Response::from_string(body).with_status_code(status));
        }
    });
    (base, asked)
}

#[test]
fn addons_are_asked_once_and_a_broken_one_hides_nothing() {
    let (good, asked) = fake(200);
    let (broken, broken_asked) = fake(500);
    let (none, none_asked) = fake(404);
    let all = || [(&good, "Good"), (&broken, "Broken"), (&none, "None")].iter().map(|(b, n)| Addon::new(&format!("{b}/k/manifest.json?t=1"), n).unwrap()).collect::<Vec<_>>();
    let addons = Addons::default();
    let find = |ask: bool| addons.find_in(all(), true, 7, Some((1, 2)), ask, || Some("tt77".into()));
    let before = find(false);
    assert!(!before.whole && before.streams.is_empty(), "nothing is asked unless wanted");
    let found = find(true);
    // A manifest that is down or missing doesn't stop an add-on being asked: only its streams' own answer says if it is silent.
    assert_eq!(found.streams.iter().map(|(a, s)| (a.name.as_str(), s.len())).collect::<Vec<_>>(), [("Good", 4), ("None", 0)]);
    assert_eq!(found.silent, ["Broken"]);
    let both = ["/k/manifest.json?t=1", "/k/stream/series/tt77:1:2.json?t=1"];
    assert_eq!(*asked.lock().unwrap(), both);
    assert_eq!(*broken_asked.lock().unwrap(), both, "its streams were asked for though its manifest failed");
    assert_eq!(*none_asked.lock().unwrap(), both);
    assert_eq!(find(true).streams[0].1[0].url.as_deref(), Some("https://d.example/n2/1"), "its answer is kept");
    assert_eq!(asked.lock().unwrap().len(), 2);
    assert!(addons.find_in(all(), false, 7, None, true, || None).streams.is_empty(), "without an IMDb id there is nothing to ask");
    assert_eq!(asked.lock().unwrap().len(), 2, "no more requests without an IMDb id");
}

#[test]
fn a_stream_answers_manifest_words_are_worked_out_once_for_all_its_fields() {
    let manifest = "https://two.example/SECRETKEY99-x/manifest.json?token=topsecret";
    let many: Vec<Value> = (0..60).map(|i| json!({
        "name": format!("SECRETKEY99-x copy {i} 1080p"),
        "title": format!("Film {i} 1080p SECRETKEY99-x"),
        "url": format!("https://a.example/{i}"),
        "behaviorHints": { "filename": format!("SECRETKEY99-x.{i}.mkv") },
    })).collect();
    cleanse_builds(true);
    let s = read_streams_for(&json!({ "streams": many }), manifest, None);
    assert_eq!(cleanse_builds(false), 1, "the manifest's key words were re-read for each field of each stream");
    assert_eq!(s.len(), 60);
    assert!(s.iter().all(|x| !x.name.contains("SECRETKEY99") && !x.file.contains("SECRETKEY99") && !x.version.contains("SECRETKEY99")),
        "a key stayed in a display field: {:?}", s[0].name);
}

#[test]
fn a_long_answer_is_cut_but_not_what_was_used() {
    let many: Vec<Value> = (0..40).map(|i| json!({ "name": "A\n1080p", "title": format!("Film {i} 1080p"), "url": format!("https://a.example/{i}") }))
        .chain([json!({ "name": "A\n720p", "title": "Film 720p", "url": "https://a.example/x" })]).collect();
    let s = read_streams(&json!({ "streams": many }));
    assert_eq!(shown(s.iter(), |_| false).len(), 13);
    assert!(shown(s.iter(), |x| x.file == "Film 30 1080p").iter().any(|x| x.file == "Film 30 1080p"));
}

#[test]
fn a_renamed_file_is_told_by_its_release() {
    let s = read_streams(&json!({ "streams": [{ "name": "A", "title": "Film 1968 2160p HDR10\n👤 4", "url": "https://a.example/1", "behaviorHints": { "filename": "Film 1968.mkv" } }] }));
    assert_eq!((s[0].file.as_str(), s[0].quality), ("Film 1968 2160p HDR10", 400));
}

#[test]
fn seasons_are_asked_for_twenty_at_a_time() {
    let show = json!({ "seasons": (0..=21).map(|n| json!({ "season_number": n })).collect::<Vec<_>>() });
    let (seasons, asks) = season_asks(&show);
    assert_eq!((seasons.len(), asks.len()), (21, 2), "without the specials");
    assert!(asks[0].starts_with("append_to_response=season/1,season/2,") && asks[0].ends_with(",season/20"));
    assert_eq!(asks[1], "append_to_response=season/21");
    assert!(season_asks(&Value::Null).1.is_empty());
}

/// A server that answers each request with what `reply` says and remembers the paths it was asked for.
fn serve(reply: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let reply = Arc::new(reply);
    std::thread::spawn(move || {
        for r in server.incoming_requests() {
            let url = r.url().to_string();
            log.lock().unwrap().push(url.clone());
            let reply = reply.clone();
            std::thread::spawn(move || {
                let (status, body) = reply(&url);
                let _ = r.respond(tiny_http::Response::from_string(body).with_status_code(status));
            });
        }
    });
    (base, asked)
}

#[test]
fn resource_addresses_encode_their_extra_arguments() {
    let a = Addon::new("https://a.example/keys=1|x/manifest.json?t=1", "A").unwrap();
    assert_eq!(resource_url(&a, "catalog", "movie", "top", &[("genre", "Sci-Fi & Fantasy"), ("skip", "100")]),
        "https://a.example/keys=1|x/catalog/movie/top/genre=Sci-Fi%20%26%20Fantasy&skip=100.json?t=1");
    assert_eq!(resource_url(&a, "meta", "series", "tt77", &[]), "https://a.example/keys=1|x/meta/series/tt77.json?t=1");
    assert_eq!(resource_url(&a, "subtitles", "movie", "tt77", &[("videoHash", "abc123"), ("videoSize", "12345")]),
        "https://a.example/keys=1|x/subtitles/movie/tt77/videoHash=abc123&videoSize=12345.json?t=1");
    assert_eq!(resource_url(&a, "catalog", "movie", "top", &[("search", "café")]),
        "https://a.example/keys=1|x/catalog/movie/top/search=caf%C3%A9.json?t=1");
}

#[test]
fn a_manifest_is_fetched_once_and_a_broken_one_is_left_out() {
    let (base, asked) = serve(|url| match url {
        "/good/manifest.json" => (200, json!({ "id": "g", "name": "Good", "resources": ["catalog"],
            "catalogs": [{ "type": "movie", "id": "top" }] }).to_string()),
        _ => (200, "not json".to_string()),
    });
    let addons = Addons::default();
    let good = Addon::new(&format!("{base}/good/manifest.json"), "Old").unwrap();
    let bad = Addon::new(&format!("{base}/bad/manifest.json"), "Bad").unwrap();
    let first = addons.manifest_json(&good).unwrap();
    assert_eq!(first.name, "Good");
    assert_eq!(first.catalogs, vec![Catalog { kind: "movie".into(), id: "top".into(), name: "top".into(), extra: vec![] }]);
    assert_eq!(addons.manifest_json(&good).unwrap(), first);
    let listed = addons.manifests_of(vec![good.clone(), bad.clone()]);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].0.id, good.id);
    assert_eq!(listed[0].1, first);
    assert!(addons.manifest_json(&bad).is_err());
    let asked = asked.lock().unwrap();
    assert_eq!(asked.iter().filter(|p| p.as_str() == "/good/manifest.json").count(), 1, "the cache answers the second ask");
    assert_eq!(asked.iter().filter(|p| p.as_str() == "/bad/manifest.json").count(), 1, "a failure is kept too");
}

#[test]
fn a_missing_answer_is_empty_and_failures_are_remembered() {
    let (base, asked) = serve(|url| match url {
        "/one/catalog/movie/gone.json" => (404, String::new()),
        "/one/manifest.json" => (200, "not json".to_string()),
        "/two/manifest.json" => (500, String::new()),
        _ => (200, json!({ "metas": [] }).to_string()),
    });
    let addons = Addons::default();
    let one = Addon::new(&format!("{base}/one/manifest.json"), "One").unwrap();
    let two = Addon::new(&format!("{base}/two/manifest.json"), "Two").unwrap();
    assert_eq!(addons.resource_at(&one, "catalog", "movie", "gone", &[]), Ok::<Value, String>(Value::Null), "a 404 is an empty answer");
    assert_eq!(addons.resource_at(&one, "catalog", "movie", "gone", &[]), Ok::<Value, String>(Value::Null));
    assert!(addons.manifest_json(&one).unwrap_err().contains("isn’t an add-on’s"));
    assert!(addons.manifest_json(&one).is_err());
    let err = addons.manifest_json(&two).unwrap_err();
    assert!(err.contains("error 500"), "{err}");
    assert!(addons.manifest_json(&two).is_err());
    let asked = asked.lock().unwrap();
    assert_eq!(asked.iter().filter(|p| p.as_str() == "/one/catalog/movie/gone.json").count(), 1, "the empty answer is kept");
    assert_eq!(asked.iter().filter(|p| p.as_str() == "/one/manifest.json").count(), 1, "a malformed one is kept too");
    assert_eq!(asked.iter().filter(|p| p.as_str() == "/two/manifest.json").count(), 1, "and a failed one");
    assert_eq!(asked.len(), 3);
}

#[test]
fn a_slow_manifest_gives_up_at_the_short_wait_and_is_remembered() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let asked = Arc::new(Mutex::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for r in server.incoming_requests() {
            *count.lock().unwrap() += 1;
            std::thread::sleep(Duration::from_millis(300));
            let _ = r.respond(tiny_http::Response::from_string("{}"));
        }
    });
    let addons = Addons { wait: Duration::from_millis(80), ..Default::default() };
    let a = Addon::new(&format!("{base}/slow/manifest.json"), "Slow").unwrap();
    assert_eq!(addons.manifest_json(&a).unwrap_err().as_str(), "it didn’t answer");
    assert_eq!(addons.manifest_json(&a).unwrap_err().as_str(), "it didn’t answer");
    assert_eq!(*asked.lock().unwrap(), 1, "its failure is remembered");
}

#[test]
fn errors_never_show_the_address_or_its_keys() {
    let (base, _) = serve(|url| if url.contains("/bad/") { (200, "not json".to_string()) } else { (500, String::new()) });
    let addons = Addons::default();
    let secret = format!("{base}/secret-key-123/manifest.json?token=topsecret");
    let a = Addon::new(&secret, "A").unwrap();
    let err = addons.manifest_json(&a).unwrap_err();
    assert!(err.contains("error 500") && !err.contains("topsecret") && !err.contains("secret-key-123") && !err.contains(base.as_str()), "{err}");
    let b = Addon::new(&format!("{base}/bad/secret-key-456/manifest.json?token=hidden"), "B").unwrap();
    let err = addons.manifest_json(&b).unwrap_err();
    assert!(err.contains("isn’t an add-on’s") && !err.contains("hidden") && !err.contains("secret-key-456") && !err.contains(base.as_str()), "{err}");
    let err = addons.resource_at(&a, "stream", "movie", "tt1", &[]).unwrap_err();
    assert!(!err.contains("topsecret") && !err.contains("secret-key-123") && !err.contains(base.as_str()), "{err}");
    let mut list = Vec::new();
    let err = addons.apply(&mut list, "add", &json!({ "address": secret })).unwrap_err();
    assert!(list.is_empty() && err.contains("Couldn’t add that add-on") && !err.contains("topsecret") && !err.contains(base.as_str()), "{err}");
    let err = address("ftp://user:secret@a.example/manifest.json").unwrap_err();
    assert!(!err.contains("secret"), "{err}");
}

#[test]
fn adding_and_removing_addons_keeps_the_old_setting_shape() {
    let (base, asked) = serve(|url| match url {
        "/one/manifest.json?k=1" => (200, json!({ "id": "one", "name": "One", "resources": ["catalog"],
            "catalogs": [{ "type": "movie", "id": "top", "name": "Top" }] }).to_string()),
        "/two/manifest.json" => (200, json!({ "id": "two", "name": "Two", "resources": [{ "name": "subtitles", "types": ["movie"] }] }).to_string()),
        "/none/manifest.json" => (200, json!({ "id": "none", "name": "None", "resources": ["addon_catalog"] }).to_string()),
        _ => (404, String::new()),
    });
    let addons = Addons::default();
    let mut list = Vec::new();
    let act = |list: &mut Vec<Addon>, action: &str, body: Value| addons.apply(list, action, &body);
    act(&mut list, "add", json!({ "address": format!("{base}/one/configure?k=1") })).unwrap();
    act(&mut list, "add", json!({ "address": format!("{base}/two/manifest.json") })).unwrap();
    let err = act(&mut list, "add", json!({ "address": format!("{base}/none/manifest.json") })).unwrap_err();
    assert_eq!(err, "This add-on has no lists, pages, subtitles or streams, so there’s nothing in it to use.", "one sentence, as it is");
    assert_eq!(list.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
    act(&mut list, "add", json!({ "address": format!("{base}/two/manifest.json") })).unwrap();
    assert_eq!(list.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["One", "Two"], "adding the same add-on replaces it");
    let rows = setting_rows(&list);
    assert_eq!(rows, json!([
        { "manifestUrl": format!("{base}/one/manifest.json?k=1"), "name": "One", "can": ["catalog"] },
        { "manifestUrl": format!("{base}/two/manifest.json"), "name": "Two", "can": ["subtitles"] }
    ]));
    for row in rows.as_array().unwrap() {
        let mut keys: Vec<&str> = row.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["can", "manifestUrl", "name"], "the old fields and ours");
    }
    let again = read_list(&rows);
    assert_eq!(again, list, "it reads back whole, what each can do too");
    let old: Vec<Value> = rows.as_array().unwrap().iter().map(|r| json!({ "manifestUrl": r["manifestUrl"], "name": r["name"] })).collect();
    assert!(read_list(&json!(old)).iter().all(|a| a.can.is_none()), "a list written by another app has no `can`: unknown until read");
    act(&mut list, "remove", json!({ "id": again[0].id.as_str() })).unwrap();
    assert_eq!(setting_rows(&list), json!([{ "manifestUrl": format!("{base}/two/manifest.json"), "name": "Two", "can": ["subtitles"] }]));
    let asked = asked.lock().unwrap();
    assert_eq!(asked.iter().filter(|p| p.as_str() == "/one/manifest.json?k=1").count(), 1);
    assert_eq!(asked.iter().filter(|p| p.as_str() == "/two/manifest.json").count(), 1, "the cached manifest answers a re-add");
}

fn age_cache(cache: &Mutex<HashMap<String, (Instant, Result<Value, String>)>>, key: &str) {
    let mut all = cache.lock().unwrap();
    let (at, _) = all.get_mut(key).expect(key);
    *at = Instant::now().checked_sub(Duration::from_secs(21)).unwrap();
}

#[test]
fn resource_ids_cannot_change_the_endpoint_or_the_query() {
    let (base, asked) = serve(|url| {
        if url.contains("/meta/") {
            (200, json!({ "meta": {} }).to_string())
        } else if url.contains("/subtitles/") {
            (200, json!({ "subtitles": [] }).to_string())
        } else {
            (200, json!({ "metas": [] }).to_string())
        }
    });
    let addons = Addons::default();
    let a = Addon::new(&format!("{base}/base/manifest.json?t=1"), "A").unwrap();
    addons.resource_at(&a, "catalog", "movie", "../../stream/movie/tt77", &[]).unwrap();
    addons.resource_at(&a, "meta", "movie", "film#2", &[]).unwrap();
    addons.resource_at(&a, "subtitles", "movie", "film?x=1", &[("videoHash", "abc")]).unwrap();
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked, [
        "/base/catalog/movie/..%2F..%2Fstream%2Fmovie%2Ftt77.json?t=1",
        "/base/meta/movie/film%232.json?t=1",
        "/base/subtitles/movie/film%3Fx%3D1/videoHash=abc.json?t=1",
    ]);
    assert!(!asked.iter().any(|u| u.starts_with("/stream/") || u.contains('#')), "the endpoint and query stayed put");
}

#[test]
fn an_addons_name_never_repeats_its_address_or_key() {
    let origin = Arc::new(Mutex::new(String::new()));
    let holder = origin.clone();
    let (base, _) = serve(move |url| {
        let origin = holder.lock().unwrap().clone();
        let (name, resources) = match url {
            "/echo/manifest.json?key=secret123" => (format!("{origin}{url}"), json!(["meta"])),
            "/key/manifest.json?key=secret123" => ("secret123".to_string(), json!(["meta"])),
            "/reject/manifest.json?key=secret456" => (format!("{origin}{url}"), json!([])),
            _ => return (404, String::new()),
        };
        (200, json!({ "id": "echo", "name": name, "resources": resources }).to_string())
    });
    *origin.lock().unwrap() = base.clone();
    let addons = Addons::default();
    let mut list = Vec::new();
    let echo = format!("{base}/echo/manifest.json?key=secret123");
    addons.apply(&mut list, "add", &json!({ "address": echo.as_str() })).unwrap();
    assert_eq!(list[0].name, "Add-on");
    assert_eq!(addons.manifest_json(&list[0]).unwrap().name, "Add-on");
    let rows = setting_rows(&list);
    assert_eq!(rows[0]["name"].as_str(), Some("Add-on"));
    assert_eq!(read_list(&rows)[0].name.as_str(), "Add-on");
    let old = read_list(&json!([{ "manifestUrl": echo.as_str(), "name": echo.as_str() }]));
    assert_eq!(old[0].name, "Add-on", "a name from an old setting is replaced when read");
    addons.apply(&mut list, "add", &json!({ "address": format!("{base}/key/manifest.json?key=secret123") })).unwrap();
    assert_eq!(list.iter().find(|a| a.id == short(&format!("{base}/key/manifest.json?key=secret123"))).unwrap().name, "Add-on");
    let err = addons.apply(&mut list, "add", &json!({ "address": format!("{base}/reject/manifest.json?key=secret456") })).unwrap_err();
    assert!(err.contains("nothing in it to use") && !err.contains("secret456") && !err.contains(&base), "{err}");
    assert!(!err.contains("..") && !err.contains(": This"), "one sentence: {err}");
    let why = named(&json!({ "id": "x", "name": "secret456 at an address", "resources": [] })).unwrap_err();
    assert!(!why.contains("secret456"), "{why}");
}

#[test]
fn a_malformed_answer_is_a_failure_that_expires_and_retries() {
    let hits = Arc::new(Mutex::new(HashMap::new()));
    let log = hits.clone();
    let (base, _) = serve(move |url| {
        let mut all = log.lock().unwrap();
        let count = all.entry(url.to_string()).or_insert(0);
        *count += 1;
        let first = *count == 1;
        if url == "/m/manifest.json" {
            (200, if first { "{}".to_string() } else { json!({ "id": "m", "name": "M", "resources": ["meta"] }).to_string() })
        } else if url == "/r/catalog/movie/top.json" {
            (200, if first { json!({ "metas": "broken" }).to_string() } else { json!({ "metas": [] }).to_string() })
        } else if url == "/r/catalog/movie/null.json" {
            (200, "null".to_string())
        } else {
            (404, String::new())
        }
    });
    let addons = Addons::default();
    let count = |url: &str| hits.lock().unwrap().get(url).copied().unwrap_or(0);
    let m = Addon::new(&format!("{base}/m/manifest.json"), "M").unwrap();
    assert!(addons.manifest_json(&m).is_err());
    assert!(addons.manifest_json(&m).is_err());
    assert_eq!(count("/m/manifest.json"), 1, "an invalid manifest is cached as a failure");
    age_cache(&addons.manifests, &format!("{base}/m/manifest.json"));
    assert_eq!(addons.manifest_json(&m).unwrap().name, "M");
    assert_eq!(count("/m/manifest.json"), 2, "after twenty seconds it is asked again");
    let r = Addon::new(&format!("{base}/r/manifest.json"), "R").unwrap();
    let key = format!("{base}/r/catalog/movie/top.json");
    assert!(addons.resource_at(&r, "catalog", "movie", "top", &[]).is_err());
    assert!(addons.resource_at(&r, "catalog", "movie", "top", &[]).is_err());
    assert_eq!(count("/r/catalog/movie/top.json"), 1, "a malformed envelope is cached as a failure");
    age_cache(&addons.resources, &key);
    assert_eq!(addons.resource_at(&r, "catalog", "movie", "top", &[]).unwrap(), json!({ "metas": [] }));
    assert_eq!(count("/r/catalog/movie/top.json"), 2);
    assert!(addons.resource_at(&r, "catalog", "movie", "null", &[]).is_err(), "HTTP 200 null is malformed");
    assert_eq!(addons.resource_at(&r, "catalog", "movie", "gone", &[]), Ok::<Value, String>(Value::Null), "a 404 stays empty");
}

#[test]
fn manifests_are_fetched_together_and_in_order() {
    let hit = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let waiter = hit.clone();
    let (slow_base, _) = serve(move |url| {
        if url == "/slow/manifest.json" {
            let (m, c) = &*waiter;
            let guard = m.lock().unwrap();
            let _ = c.wait_timeout_while(guard, Duration::from_millis(800), |done| !*done).unwrap();
            (200, json!({ "id": "slow", "name": "Slow", "resources": ["meta"] }).to_string())
        } else {
            (404, String::new())
        }
    });
    let signaller = hit.clone();
    let (fast_base, _) = serve(move |url| {
        if url == "/fast/manifest.json" {
            let (m, c) = &*signaller;
            *m.lock().unwrap() = true;
            c.notify_all();
            (200, json!({ "id": "fast", "name": "Fast", "resources": ["meta"] }).to_string())
        } else {
            (404, String::new())
        }
    });
    let slow = Addon::new(&format!("{slow_base}/slow/manifest.json"), "Slow").unwrap();
    let fast = Addon::new(&format!("{fast_base}/fast/manifest.json"), "Fast").unwrap();
    let addons = Addons::default();
    let started = Instant::now();
    let listed = addons.manifests_of(vec![slow, fast]);
    let took = started.elapsed();
    assert_eq!(listed.iter().map(|(a, _)| a.name.as_str()).collect::<Vec<_>>(), ["Slow", "Fast"]);
    assert!(took < Duration::from_millis(600), "fetched together, not one by one: {took:?}");
}

#[test]
fn slow_manifests_are_all_fetched_together_in_one_wait() {
    let (base, asked) = serve(|url| {
        std::thread::sleep(Duration::from_millis(250));
        let id = url.trim_start_matches('/').trim_end_matches("/manifest.json");
        (200, json!({ "id": id, "name": id, "resources": ["meta"] }).to_string())
    });
    let addons = Addons { wait: Duration::from_secs(2), queued: Duration::from_secs(2), ..Default::default() };
    let list: Vec<Addon> = (0..10).map(|i| Addon::new(&format!("{base}/a{i}/manifest.json"), &format!("A{i}")).unwrap()).collect();
    let started = Instant::now();
    let listed = addons.manifests_of(list);
    let took = started.elapsed();
    assert_eq!(listed.len(), 10);
    assert_eq!(asked.lock().unwrap().len(), 10, "each manifest is asked once");
    assert!(took < Duration::from_millis(600), "ten slow manifests were fetched together, not in waves of four: {took:?}");
}

#[test]
fn cached_manifests_fan_out_without_a_thread_burst() {
    let (base, asked) = serve(|url| {
        let id = url.trim_start_matches('/').trim_end_matches("/manifest.json");
        (200, json!({ "id": id, "name": id, "resources": ["meta"] }).to_string())
    });
    let addons = Arc::new(Addons::default());
    let list: Vec<Addon> = (0..12).map(|i| Addon::new(&format!("{base}/c{i}/manifest.json"), &format!("C{i}")).unwrap()).collect();
    let first = addons.manifests_of(list.clone());
    assert_eq!(first.len(), 12);
    let before_asked = asked.lock().unwrap().len();
    let baseline = std::fs::read_dir("/proc/self/task").unwrap().count();
    let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let watching = Arc::new(AtomicBool::new(true));
    let watch_peak = peak.clone();
    let watch_on = watching.clone();
    let watcher = std::thread::spawn(move || {
        while watch_on.load(std::sync::atomic::Ordering::Relaxed) {
            let now = std::fs::read_dir("/proc/self/task").map(|d| d.count()).unwrap_or(0);
            watch_peak.fetch_max(now, std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let start = Arc::new(std::sync::Barrier::new(9));
    let mut callers = Vec::new();
    for _ in 0..8 {
        let (addons, list, start) = (addons.clone(), list.clone(), start.clone());
        callers.push(std::thread::spawn(move || {
            start.wait();
            for _ in 0..10 {
                assert_eq!(addons.manifests_of(list.clone()).len(), 12);
            }
        }));
    }
    start.wait();
    for c in callers { c.join().unwrap(); }
    watching.store(false, Ordering::Relaxed);
    watcher.join().unwrap();
    assert_eq!(asked.lock().unwrap().len(), before_asked, "cached manifests were not fetched again");
    let extra = peak.load(Ordering::Relaxed).saturating_sub(baseline);
    assert!(extra < 32, "cached manifests spawned {} extra threads; eight callers should need only their own", extra.saturating_sub(8));
}

#[test]
fn concurrent_requests_for_one_manifest_share_a_fetch() {
    let seen = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let (s, g) = (seen.clone(), gate.clone());
    let (base, asked) = serve(move |url| {
        if url == "/a/manifest.json" {
            {
                let (m, c) = &*s;
                *m.lock().unwrap() = true;
                c.notify_all();
            }
            {
                let (m, c) = &*g;
                let guard = m.lock().unwrap();
                let _ = c.wait_timeout_while(guard, Duration::from_secs(2), |open| !*open).unwrap();
            }
            (200, json!({ "id": "a", "name": "A", "resources": ["meta"] }).to_string())
        } else {
            (404, String::new())
        }
    });
    let addons = Arc::new(Addons::default());
    let a = Addon::new(&format!("{base}/a/manifest.json"), "A").unwrap();
    let (add1, a1) = (addons.clone(), a.clone());
    let (add2, a2) = (addons.clone(), a.clone());
    let t1 = std::thread::spawn(move || add1.manifest_json(&a1));
    let t2 = std::thread::spawn(move || add2.manifest_json(&a2));
    {
        let (m, c) = &*seen;
        let guard = m.lock().unwrap();
        let _ = c.wait_timeout_while(guard, Duration::from_secs(2), |seen| !*seen).unwrap();
    }
    std::thread::sleep(Duration::from_millis(80));
    {
        let (m, c) = &*gate;
        *m.lock().unwrap() = true;
        c.notify_all();
    }
    assert!(t1.join().unwrap().is_ok() && t2.join().unwrap().is_ok());
    let hits = asked.lock().unwrap().iter().filter(|u| u.as_str() == "/a/manifest.json").count();
    assert_eq!(hits, 1, "the second request waited and used the first answer");
}

#[test]
fn overlapping_list_changes_keep_each_others_edits() {
    let seen = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let (s, g) = (seen.clone(), gate.clone());
    let (slow_base, _) = serve(move |url| {
        if url == "/slow/manifest.json" {
            {
                let (m, c) = &*s;
                *m.lock().unwrap() = true;
                c.notify_all();
            }
            {
                let (m, c) = &*g;
                let guard = m.lock().unwrap();
                let _ = c.wait_timeout_while(guard, Duration::from_secs(2), |open| !*open).unwrap();
            }
            (200, json!({ "id": "slow", "name": "Slow", "resources": ["meta"] }).to_string())
        } else {
            (404, String::new())
        }
    });
    let (fast_base, _) = serve(|url| {
        if url == "/fast/manifest.json" {
            (200, json!({ "id": "fast", "name": "Fast", "resources": ["meta"] }).to_string())
        } else {
            (404, String::new())
        }
    });
    let addons = Arc::new(Addons::default());
    let old = Addon::new("https://old.example/manifest.json", "Old").unwrap();
    let old_id = old.id.clone();
    let store = Arc::new(Mutex::new(vec![old]));
    let (add_a, store_a) = (addons.clone(), store.clone());
    let slow_at = format!("{slow_base}/slow/manifest.json");
    let waiter = std::thread::spawn(move || {
        let read = || store_a.lock().unwrap().clone();
        let write = |rows: &[Addon]| {
            *store_a.lock().unwrap() = rows.to_vec();
            Ok::<(), String>(())
        };
        add_a.change("add", &json!({ "address": slow_at }), read, write)
    });
    {
        let (m, c) = &*seen;
        let guard = m.lock().unwrap();
        let _ = c.wait_timeout_while(guard, Duration::from_secs(2), |seen| !*seen).unwrap();
    }
    let read = || store.lock().unwrap().clone();
    let write = |rows: &[Addon]| {
        *store.lock().unwrap() = rows.to_vec();
        Ok::<(), String>(())
    };
    addons.change("remove", &json!({ "id": old_id }), read, write).unwrap();
    let read = || store.lock().unwrap().clone();
    let write = |rows: &[Addon]| {
        *store.lock().unwrap() = rows.to_vec();
        Ok::<(), String>(())
    };
    addons.change("add", &json!({ "address": format!("{fast_base}/fast/manifest.json") }), read, write).unwrap();
    {
        let (m, c) = &*gate;
        *m.lock().unwrap() = true;
        c.notify_all();
    }
    waiter.join().unwrap().unwrap();
    let names: Vec<String> = store.lock().unwrap().iter().map(|a| a.name.clone()).collect();
    assert_eq!(names.iter().map(String::as_str).collect::<Vec<_>>(), ["Fast", "Slow"], "the slow add keeps the fast add and the removal");
}

#[test]
fn only_addons_declaring_streams_are_asked_for_them() {
    let (base, asked) = serve(|url| match url {
        "/subs/manifest.json" => (200, json!({ "id": "subs", "name": "Subs", "resources": ["subtitles"], "types": ["movie"] }).to_string()),
        "/streams/manifest.json" => (200, json!({ "id": "streams", "name": "Streams", "resources": ["stream"] }).to_string()),
        "/streams/stream/movie/tt77.json" => (200, json!({ "streams": [
            { "name": "A 1080p", "title": "Film 1080p.mkv", "url": "https://v.example/1" }] }).to_string()),
        _ => (404, String::new()),
    });
    let addons = Addons::default();
    let mut list = Vec::new();
    addons.apply(&mut list, "add", &json!({ "address": format!("{base}/subs/manifest.json") })).unwrap();
    let subs = list[0].clone();
    let found = addons.find_in(vec![subs.clone()], false, 7, None, true, || Some("tt77".into()));
    assert!(found.streams.is_empty() && found.silent.is_empty(), "a subtitles-only add-on is not a stream provider");
    let found = addons.find_in(vec![subs], false, 7, None, false, || Some("tt77".into()));
    assert!(found.streams.is_empty());
    assert!(!asked.lock().unwrap().iter().any(|u| u.contains("/stream/")), "it was never asked for streams");
    let streams = Addon::new(&format!("{base}/streams/manifest.json"), "Streams").unwrap();
    let before = asked.lock().unwrap().len();
    let quiet = addons.find_in(vec![streams.clone()], false, 7, None, false, || Some("tt77".into()));
    assert!(quiet.streams.is_empty() && !quiet.whole);
    assert_eq!(asked.lock().unwrap().len(), before, "ask false makes no request");
    let live = addons.find_in(vec![streams], false, 7, None, true, || Some("tt77".into()));
    assert_eq!(live.streams.len(), 1);
    assert_eq!(live.streams[0].1[0].url.as_deref(), Some("https://v.example/1"));
    let asked = asked.lock().unwrap().clone();
    assert!(asked.iter().any(|u| u.as_str() == "/streams/manifest.json"));
    assert!(asked.iter().any(|u| u.as_str() == "/streams/stream/movie/tt77.json"));
}

#[test]
fn a_quick_lookup_that_blocks_is_left_behind_at_its_deadline() {
    let began = Arc::new(Mutex::new(None));
    let mark = began.clone();
    let got = bounded(Instant::now() + Duration::from_secs(3), Duration::from_millis(60), move |_| {
        *mark.lock().unwrap() = Some(Instant::now());
        std::thread::sleep(Duration::from_millis(250));
        7
    });
    assert!(matches!(got, Bounded::Late), "a blocked name lookup or connection does not hold the caller");
    let began = began.lock().unwrap().expect("it started");
    assert!(began.elapsed() < Duration::from_millis(220), "it returned near its deadline, counted from its start: {:?}", began.elapsed());
}

/// Takes every stream worker until `release` and says when each has one.
fn hold_stream_workers() -> Arc<(Mutex<bool>, std::sync::Condvar)> {
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let (began, heard) = std::sync::mpsc::channel();
    for _ in 0..STREAM_WORKERS {
        let (gate, began) = (gate.clone(), began.clone());
        stream_workers().lock().unwrap().send(Box::new(move || {
            let _ = began.send(());
            let (open, change) = &*gate;
            let _ = change.wait_timeout_while(open.lock().unwrap(), Duration::from_secs(3), |open| !*open).unwrap();
        })).unwrap();
    }
    for _ in 0..STREAM_WORKERS {
        heard.recv_timeout(Duration::from_secs(5)).expect("every stream worker was taken");
    }
    gate
}

/// Takes every worker of the pool until `release` and says when each has one.
fn hold_workers() -> Arc<(Mutex<bool>, std::sync::Condvar)> {
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let (began, heard) = std::sync::mpsc::channel();
    for _ in 0..WORKERS {
        let (gate, began) = (gate.clone(), began.clone());
        workers().lock().unwrap().send(Box::new(move || {
            let _ = began.send(());
            let (open, change) = &*gate;
            let _ = change.wait_timeout_while(open.lock().unwrap(), Duration::from_secs(3), |open| !*open).unwrap();
        })).unwrap();
    }
    for _ in 0..WORKERS {
        heard.recv_timeout(Duration::from_secs(5)).expect("every worker was taken");
    }
    gate
}

fn release(gate: &(Mutex<bool>, std::sync::Condvar)) {
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
}

#[test]
fn a_lookup_that_found_no_worker_is_never_run() {
    let gate = hold_workers();
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = ran.clone();
    let got = bounded(Instant::now() + Duration::from_millis(50), Duration::from_secs(1), move |_| flag.store(true, std::sync::atomic::Ordering::Relaxed));
    assert!(matches!(got, Bounded::Unsent));
    release(&gate);
    std::thread::sleep(Duration::from_millis(150));
    assert!(!ran.load(std::sync::atomic::Ordering::Relaxed), "nobody waits for it, so it doesn’t go and ask");
}

#[test]
fn a_wait_for_a_worker_is_no_failure_of_the_addon() {
    let (base, asked) = serve(|url| match url {
        "/q/manifest.json" => (200, json!({ "id": "q", "name": "Q", "resources": ["catalog"] }).to_string()),
        _ => (200, json!({ "metas": [] }).to_string()),
    });
    let addons = Addons { queued: Duration::from_millis(100), ..Default::default() };
    let at = format!("{base}/q/manifest.json");
    let a = Addon::new(&at, "Q").unwrap();
    let gate = hold_workers();
    assert_eq!(addons.manifest_json(&a).unwrap_err(), BUSY);
    assert_eq!(addons.resource_at(&a, "catalog", "movie", "top", &[]).unwrap_err(), BUSY);
    let err = addons.apply(&mut Vec::new(), "add", &json!({ "address": at.as_str() })).unwrap_err();
    assert_eq!(err, "Couldn’t add that add-on: too many lookups were waiting.");
    assert!(asked.lock().unwrap().is_empty(), "nothing was sent");
    release(&gate);
    assert_eq!(addons.manifest_json(&a).unwrap().name, "Q", "not kept as its failure: the next ask goes through");
    assert_eq!(addons.resource_at(&a, "catalog", "movie", "top", &[]), Ok(json!({ "metas": [] })));
    assert_eq!(asked.lock().unwrap().len(), 2, "each asked once, only now");
}

#[test]
fn a_deadline_starts_when_its_request_starts() {
    let (base, _) = serve(|_| {
        std::thread::sleep(Duration::from_millis(200));
        (200, json!({ "metas": [] }).to_string())
    });
    let addons = Addons { wait: Duration::from_millis(350), queued: Duration::from_secs(3), ..Default::default() };
    let a = Addon::new(&format!("{base}/s/manifest.json"), "S").unwrap();
    let gate = hold_workers();
    let opener = std::thread::spawn({
        let gate = gate.clone();
        move || {
            std::thread::sleep(Duration::from_millis(250));
            release(&gate);
        }
    });
    // 250 ms in the queue and 200 ms to answer: more than the 350 ms in all, less than that for the request itself.
    assert_eq!(addons.resource_at(&a, "catalog", "movie", "top", &[]), Ok(json!({ "metas": [] })));
    opener.join().unwrap();
}

#[test]
fn a_redirect_gets_only_the_time_left() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let origin = base.clone();
    std::thread::spawn(move || {
        for r in server.incoming_requests() {
            let url = r.url().to_string();
            log.lock().unwrap().push(url.clone());
            let origin = origin.clone();
            std::thread::spawn(move || {
                let head = |n: &str, v: &str| tiny_http::Header::from_bytes(n, v).unwrap();
                let reply = match url.as_str() {
                    "/a/catalog/movie/go.json" => {
                        std::thread::sleep(Duration::from_millis(100));
                        tiny_http::Response::from_string("").with_status_code(302)
                            .with_header(head("Location", &format!("{origin}/a/catalog/movie/late.json")))
                    }
                    "/a/catalog/movie/late.json" => {
                        std::thread::sleep(Duration::from_millis(260));
                        tiny_http::Response::from_string(json!({ "metas": [] }).to_string())
                    }
                    _ => tiny_http::Response::from_string("").with_status_code(404),
                };
                let _ = r.respond(reply);
            });
        }
    });
    let addons = Addons { wait: Duration::from_millis(300), ..Default::default() };
    let a = Addon::new(&format!("{base}/a/manifest.json"), "A").unwrap();
    let started = Instant::now();
    let err = addons.resource_at(&a, "catalog", "movie", "go", &[]).unwrap_err();
    assert_eq!(err.as_str(), "it didn’t answer");
    assert!(started.elapsed() < Duration::from_millis(500), "redirect kept the one deadline: {:?}", started.elapsed());
    assert!(asked.lock().unwrap().iter().any(|u| u.as_str() == "/a/catalog/movie/late.json"), "the redirect was followed");
}

#[test]
fn a_key_anywhere_in_an_address_is_kept_out_of_what_the_addon_says() {
    let caught = |manifest: &str, name: &str| safe_name(name, manifest) == "Add-on";
    for (manifest, name) in [
        ("https://a.example/realdebrid=SECRETKEY/manifest.json", "Torrentio SECRETKEY"),
        ("https://a.example/debrid=KEYKEYKEY|limit=5/manifest.json", "Streams (KEYKEYKEY)"),
        ("https://a.example/Zk9Qx7Lm/manifest.json", "zk9qx7lm films"),
        ("https://a.example/token=abc%20defgh/manifest.json", "abc defgh"),
        ("https://a.example/manifest.json?token=abc123456", "abc123456"),
        ("https://a.example/manifest.json?a=1&token=abc%2Fdefgh", "abc/defgh"),
        ("https://user:hunter22@a.example/manifest.json", "Hunter22"),
        ("https://a.example/one/two=thirdkey/manifest.json", "thirdkey"),
    ] {
        assert!(caught(manifest, name), "{name} in {manifest}");
    }
    for (manifest, name) in [
        ("https://torrentio.strem.fun/torrentio/manifest.json", "Torrentio"),
        ("https://a.example/manifest.json", "My manifest.json add-on"),
        ("https://a.example/stable/stremio/manifest.json", "Stable Stremio streams"),
        ("https://a.example/key=ab12c/manifest.json", "ab12c"),
        ("https://user:pw@a.example/manifest.json", "Films"),
        ("https://a.example/manifest.json?t=1", "Films 1"),
    ] {
        assert_eq!(safe_name(name, manifest), name, "{name} in {manifest}");
    }
    // A catalog's name is the add-on's word too.
    let (base, _) = serve(|_| (200, json!({ "id": "c", "name": "SECRETKEY99 add-on", "resources": ["catalog"],
        "catalogs": [{ "type": "movie", "id": "top", "name": "SECRETKEY99 picks" }, { "type": "movie", "id": "new", "name": "New films" }] }).to_string()));
    let a = Addon::new(&format!("{base}/tok=SECRETKEY99/manifest.json"), "x").unwrap();
    let m = Addons::default().manifest_json(&a).unwrap();
    assert_eq!((m.name.as_str(), m.catalogs[0].name.as_str(), m.catalogs[1].name.as_str()), ("Add-on", "List", "New films"));
}

#[test]
fn one_sentence_is_one_sentence() {
    let (base, _) = serve(|url| match url {
        "/empty/manifest.json" => (200, "{}".to_string()),
        "/none/manifest.json" => (200, json!({ "id": "n", "name": "N", "resources": ["addon_catalog"] }).to_string()),
        "/down/manifest.json" => (500, String::new()),
        _ => (404, String::new()),
    });
    let addons = Addons::default();
    let add = |name: &str| addons.apply(&mut Vec::new(), "add", &json!({ "address": format!("{base}/{name}/manifest.json") })).unwrap_err();
    assert_eq!(add("empty"), "There’s no Stremio add-on at that address.");
    assert_eq!(add("gone"), "There’s no Stremio add-on at that address.", "a missing manifest says so too");
    assert_eq!(add("none"), "This add-on has no lists, pages, subtitles or streams, so there’s nothing in it to use.");
    assert_eq!(add("down"), "Couldn’t add that add-on: it answered with error 500.");
}

#[test]
fn what_an_addon_can_do_is_read_once_and_kept_with_it() {
    let m = parse_manifest(&json!({ "id": "x", "name": "X", "resources": ["catalog", { "name": "stream", "types": ["movie"] }, "subtitles"] })).unwrap();
    let can = Can::of(&m);
    assert_eq!(can, Can { movie_streams: true, series_streams: false, subtitles: true, catalog: true, meta: false });
    assert!(can.streams(false) && !can.streams(true));
    assert_eq!(can.words(), ["movie-streams", "subtitles", "catalog"]);
    assert_eq!(Can::read(&json!(can.words())), Some(can));
    assert_eq!(Can::read(&json!([])), Some(Can::default()), "known to do nothing is not unknown");
    assert!(Can::read(&Value::Null).is_none() && Can::read(&json!("catalog")).is_none());
    // Saved with the add-on, it reads back after a restart.
    let at = Addon::new("https://a.example/manifest.json", "A").map(|a| Addon { can: Some(can), ..a }).unwrap();
    assert_eq!(read_list(&setting_rows(&[at.clone()])), [at]);
}

#[test]
fn a_subtitles_only_addon_stays_out_of_streams_after_a_restart() {
    let (base, asked) = serve(|url| match url {
        "/subs/manifest.json" => (200, json!({ "id": "subs", "name": "Subs", "resources": ["subtitles"] }).to_string()),
        _ => (404, String::new()),
    });
    let mut list = Vec::new();
    Addons::default().apply(&mut list, "add", &json!({ "address": format!("{base}/subs/manifest.json") })).unwrap();
    // A new start has none of the cached answers, only the saved list.
    let restarted = Addons::default();
    let saved = read_list(&setting_rows(&list));
    assert_eq!(restarted.stream_ready(&saved[0], false), Some(false), "kept beside its name, not in the cache");
    let found = restarted.find_in(saved, false, 7, None, true, || Some("tt77".into()));
    assert!(found.streams.is_empty() && found.silent.is_empty() && found.whole);
    assert_eq!(asked.lock().unwrap().len(), 1, "only the manifest read when it was added; no stream request, no second manifest");
    // One saved before `can` was kept is asked, and learns it from its manifest.
    let old = read_list(&json!([{ "manifestUrl": format!("{base}/subs/manifest.json"), "name": "Subs" }]));
    assert_eq!(restarted.stream_ready(&old[0], false), None);
    assert!(restarted.find_in(old.clone(), false, 7, None, true, || Some("tt77".into())).streams.is_empty());
    assert_eq!(restarted.stream_ready(&old[0], false), Some(false), "learnt from the manifest now read");
    assert!(!asked.lock().unwrap().iter().any(|u| u.contains("/stream/")));
}

#[test]
fn a_stream_addon_whose_manifest_fails_is_still_asked_every_time() {
    let (base, asked) = serve(|url| match url {
        "/s/stream/movie/tt77.json" => (200, json!({ "streams": [{ "name": "A 1080p", "title": "Film 1080p.mkv", "url": "https://v.example/1" }] }).to_string()),
        _ => (500, String::new()),
    });
    let addons = Addons::default();
    let a = Addon::new(&format!("{base}/s/manifest.json"), "S").unwrap();
    let find = || addons.find_in(vec![a.clone()], false, 7, None, true, || Some("tt77".into()));
    for round in 1..=2 {
        let found = find();
        assert_eq!((found.streams.len(), found.silent.len(), found.whole), (1, 0, true), "round {round}");
    }
    assert_eq!(addons.stream_ready(&a, false), None, "a manifest never read says nothing");
    // The failure is cached for a while and then asked again: the add-on still is.
    age_cache(&addons.manifests, &a.manifest);
    addons.kept.lock().unwrap().clear();
    assert_eq!(find().streams.len(), 1);
    // Known to have streams, it is asked without any manifest.
    let known = Addon { can: Some(Can { movie_streams: true, ..Default::default() }), ..a.clone() };
    let before = asked.lock().unwrap().iter().filter(|u| u.contains("manifest")).count();
    addons.kept.lock().unwrap().clear();
    assert_eq!(addons.find_in(vec![known], false, 7, None, true, || Some("tt77".into())).streams.len(), 1);
    assert_eq!(asked.lock().unwrap().iter().filter(|u| u.contains("manifest")).count(), before, "no manifest was asked for");
}

#[test]
fn what_an_addon_learnt_is_newer_than_what_was_saved() {
    let addons = Addons::default();
    let saved = Addon::new("https://a.example/manifest.json", "A").map(|a| Addon { can: Some(Can { movie_streams: true, ..Default::default() }), ..a }).unwrap();
    assert_eq!(addons.stream_ready(&saved, false), Some(true));
    addons.learnt.lock().unwrap().insert(saved.id.clone(), Can::default());
    assert_eq!(addons.stream_ready(&saved, false), Some(false), "its manifest no longer says streams");
    assert!(addons.stream_ready(&Addon { id: crate::free::ADDON.into(), can: Some(Can::default()), ..saved }, false) == Some(true), "core's own always may");
}

#[test]
fn torrent_rows_stay_when_no_addon_serves_streams() {
    let season = json!({ "episodes": [{ "episode_number": 1, "air_date": "2020-01-01" }, { "episode_number": 2, "air_date": "2020-01-08" }] });
    let mut positions = serde_json::Map::new();
    positions.insert("tor|show:7:1:1|aa11".into(), json!({ "p": 1000, "d": 2000, "t": 5 }));
    let known = positions_of(&positions, true, 7);
    let rows = list_episodes(7, &[(1, &season)], &known, Some(&known[&Some((1, 1))].0), SourcePolicy::default(), "2026-12-29");
    let keys = |v: Vec<Value>| v.iter().map(|e| e["mediaKey"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(keys(only_torrents_unless(rows.clone(), false)), ["tor|show:7:1:1|aa11", "tor|show:7:1:2|after.aa11"], "the place and the next episode stay");
    // Rows for an add-on need one that may serve streams.
    let other = list_episodes(7, &[(1, &season)], &HashMap::new(), None, SourcePolicy::default(), "2026-12-29");
    assert!(only_torrents_unless(other.clone(), false).is_empty());
    assert_eq!(only_torrents_unless(other, true).len(), 2);
    assert_eq!(only_torrents_unless(rows, true).len(), 2);
}


#[test]
fn an_opening_handed_out_again_does_not_build_the_addon_list_again() {
    let one = Addon::new("https://one.example/manifest.json", "One").map(|a| Addon { can: Some(Can { movie_streams: true, ..Default::default() }), ..a }).unwrap();
    let addons = Addons::default();
    let streams = read_streams(&json!({ "streams": [{ "name": "A 1080p", "title": "F.1080p.mkv", "url": "https://x/1" }] }));
    addons.kept.lock().unwrap().insert(format!("{}|false|7|None", one.id), (Instant::now(), Some(Arc::new(streams))));
    let title = key("add|any|movie:7|h0");
    let builds = std::sync::atomic::AtomicUsize::new(0);
    let look = |_: &Stream, _: Duration| Look::Film("https://x/film".into());
    let mut open = || addons.open(|| {
        builds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        vec![one.clone()]
    }, &title, None, true, &|| None, &look);
    assert_eq!(open().map(|(url, _)| url).as_deref(), Some("https://x/film"));
    assert_eq!(open().map(|(url, _)| url).as_deref(), Some("https://x/film"), "the second ask uses the opening at hand");
    assert_eq!(builds.load(std::sync::atomic::Ordering::SeqCst), 1, "the add-on list is built once, not for every ask");
}


#[test]
fn what_a_manifest_taught_is_written_once_and_only_when_new() {
    let (base, _) = serve(|url| match url {
        "/a/manifest.json" => (200, json!({ "id": "a", "name": "A", "resources": ["meta"] }).to_string()),
        "/b/manifest.json" => (200, json!({ "id": "b", "name": "B", "resources": ["catalog"] }).to_string()),
        _ => (404, String::new()),
    });
    let addons = Addons::default();
    let a = Addon::new(&format!("{base}/a/manifest.json"), "A").unwrap();
    let b = Addon::new(&format!("{base}/b/manifest.json"), "B").unwrap();
    let (reads, writes) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0));
    let remember = || addons.remember_into(
        || {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            vec![a.clone(), b.clone()]
        },
        |rows| {
            writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            rows.iter().any(|r| r.can.is_some())
        },
    );
    addons.manifest_json(&a).unwrap();
    remember();
    assert_eq!((reads.load(std::sync::atomic::Ordering::SeqCst), writes.load(std::sync::atomic::Ordering::SeqCst)), (1, 1));
    addons.manifest_json(&a).unwrap();
    remember();
    assert_eq!((reads.load(std::sync::atomic::Ordering::SeqCst), writes.load(std::sync::atomic::Ordering::SeqCst)), (1, 1), "nothing new was learnt, so the list isn't read again");
    addons.manifest_json(&b).unwrap();
    remember();
    assert_eq!((reads.load(std::sync::atomic::Ordering::SeqCst), writes.load(std::sync::atomic::Ordering::SeqCst)), (2, 2), "a new manifest is written");
}

#[test]
fn concurrent_stream_lookups_share_the_bounded_stream_workers() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (active, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (a, m) = (active.clone(), most.clone());
    let (base, _) = serve(move |url| {
        if !url.contains("/stream/") {
            return (404, String::new());
        }
        let now = a.fetch_add(1, Ordering::SeqCst) + 1;
        m.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(250));
        a.fetch_sub(1, Ordering::SeqCst);
        (200, json!({ "streams": [{ "name": "A 1080p", "title": "Film 1080p.mkv", "url": "https://v.example/1" }] }).to_string())
    });
    let addons = Arc::new(Addons::default());
    let start = Arc::new(std::sync::Barrier::new(3));
    let mut calls = Vec::new();
    for who in 0..2 {
        let (addons, start, base) = (addons.clone(), start.clone(), base.clone());
        calls.push(std::thread::spawn(move || {
            let list: Vec<Addon> = (0..4)
                .map(|i| {
                    Addon::new(&format!("{base}/c{who}a{i}/manifest.json"), &format!("C{who}A{i}"))
                        .map(|a| Addon { can: Some(Can { movie_streams: true, ..Default::default() }), ..a })
                        .unwrap()
                })
                .collect();
            start.wait();
            addons.find_in(list, false, 7, None, true, || Some("tt77".into()))
        }));
    }
    start.wait();
    for call in calls {
        let found = call.join().expect("lookup thread finished");
        assert_eq!(found.streams.len(), 4, "each add-on's answer is kept");
        assert_eq!(found.streams.iter().map(|(_, s)| s.len()).sum::<usize>(), 4);
    }
    let peak = most.load(Ordering::SeqCst);
    assert!(peak <= STREAM_WORKERS, "two lookups together sent {peak} stream requests at once, more than the {STREAM_WORKERS} shared stream workers");
}

#[test]
fn a_stream_lookup_stops_at_one_deadline_and_leaves_queued_addons_unasked() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let (base, _) = serve(move |url| {
        if !url.contains("/stream/") {
            return (404, String::new());
        }
        h.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1500));
        (200, json!({ "streams": [{ "name": "A 1080p", "title": "Film 1080p.mkv", "url": "https://v.example/1" }] }).to_string())
    });
    let addons = Addons { stream_wait: Duration::from_millis(200), ..Default::default() };
    let list: Vec<Addon> = (0..12)
        .map(|i| {
            Addon::new(&format!("{base}/s{i}/manifest.json"), &format!("S{i}"))
                .map(|a| Addon { can: Some(Can { movie_streams: true, ..Default::default() }), ..a })
                .unwrap()
        })
        .collect();
    let started = Instant::now();
    let found = addons.find_in(list, false, 7, None, true, || Some("tt77".into()));
    let took = started.elapsed();
    assert!(took < Duration::from_millis(900), "one deadline cuts all slow add-ons together: {took:?}");
    assert!(found.streams.is_empty());
    assert_eq!(found.silent.len(), 12, "every add-on is named, answered or not");
    assert!(!found.whole, "add-ons that never got a worker are not marked as failed");
    let asked = hits.load(Ordering::SeqCst);
    assert!(asked < 12, "queued add-ons were sent at once: {asked} of 12 were started");
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(hits.load(Ordering::SeqCst), asked, "a lookup that gave up sends nothing more");
}

#[test]
fn slow_stream_lookups_do_not_hold_up_quick_addon_lookups() {
    let (base, _) = serve(|url| match url {
        "/q/manifest.json" => (200, json!({ "id": "q", "name": "Q", "resources": ["catalog"] }).to_string()),
        _ => (404, String::new()),
    });
    let addons = Addons::default();
    let a = Addon::new(&format!("{base}/q/manifest.json"), "Q").unwrap();
    let gate = hold_stream_workers();
    let started = Instant::now();
    assert_eq!(addons.manifest_json(&a).unwrap().name, "Q", "the quick workers still answer");
    assert!(started.elapsed() < Duration::from_secs(2), "a quick lookup waited for the stream workers: {:?}", started.elapsed());
    release(&gate);
}

#[test]
fn an_addon_redirect_to_another_local_host_is_never_asked() {
    let target = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let target_base = format!("http://localhost:{}", target.server_addr().to_ip().unwrap().port());
    let hits = Arc::new(Mutex::new(0usize));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for r in target.incoming_requests() {
            *seen.lock().unwrap() += 1;
            let _ = r.respond(tiny_http::Response::from_string(json!({ "metas": [] }).to_string()));
        }
    });
    let first = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let first_base = format!("http://{}", first.server_addr());
    let to = format!("{target_base}/catalog/movie/top.json");
    std::thread::spawn(move || {
        for r in first.incoming_requests() {
            let location = tiny_http::Header::from_bytes("Location", to.as_str()).unwrap();
            let _ = r.respond(tiny_http::Response::from_string("").with_status_code(302).with_header(location));
        }
    });
    let a = Addon::new(&format!("{first_base}/a/manifest.json"), "A").unwrap();
    let addons = Addons::default();
    assert!(addons.resource_at(&a, "catalog", "movie", "top", &[]).is_err(), "the redirect to another local authority was followed");
    let s = Stream { url: Some(format!("{first_base}/start")), source: first_base.clone(), ..Default::default() };
    assert!(matches!(look(&s, Duration::from_secs(2)), Look::Not(_)), "a stream probe followed the redirect");
    assert_eq!(*hits.lock().unwrap(), 0, "the other local server was asked");
}

#[test]
fn sensitive_headers_do_not_survive_a_redirect_to_another_origin() {
    let addon = Addon::new("https://origin.example/manifest.json", "Origin")
        .map(|a| Addon { can: Some(Can { movie_streams: true, ..Default::default() }), ..a }).unwrap();
    let mut stream = read_streams(&json!({ "streams": [{ "name": "A 1080p", "title": "F.1080p.mkv", "url": "https://origin.example/1" }] }))[0].clone();
    stream.headers = vec![("Authorization".into(), "Bearer secret".into()), ("Cookie".into(), "sid=1".into()), ("Referer".into(), "https://origin.example".into())];
    let title = key("add|any|movie:7|h0");
    let open = |final_url: &'static str| {
        let addons = Addons::default();
        addons.kept.lock().unwrap().insert(format!("{}|false|7|None", addon.id), (Instant::now(), Some(Arc::new(vec![stream.clone()]))));
        let look = move |_: &Stream, _: Duration| Look::Film(final_url.into());
        addons.open(|| vec![addon.clone()], &title, None, true, &|| None, &look).unwrap()
    };
    let (url, headers) = open("https://cdn.example/final");
    assert_eq!(url, "https://cdn.example/final");
    assert!(headers.iter().all(|(k, _)| !["authorization", "cookie"].contains(&k.to_ascii_lowercase().as_str())), "credentials followed the redirect: {headers:?}");
    assert!(headers.iter().any(|(k, _)| k == "Referer"));
    let (_, same) = open("https://origin.example/final");
    assert!(same.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")), "same-origin headers were stripped");
}

#[test]
fn a_stream_answer_never_sends_back_the_addons_key_in_a_name_or_file() {
    let (base, _) = serve(|_| (200, json!({ "streams": [
        { "name": "Source SECRETKEY99 1080p", "title": "Film SECRETKEY99 1080p.mkv", "url": "https://cdn.example/1",
          "behaviorHints": { "filename": "Film.SECRETKEY99.1080p.mkv", "bingeGroup": "SECRETKEY99|1080p" } }
    ] }).to_string()));
    let a = Addon::new(&format!("{base}/tok=SECRETKEY99/manifest.json"), "A")
        .map(|a| Addon { can: Some(Can { movie_streams: true, ..Default::default() }), ..a }).unwrap();
    let addons = Addons::default();
    let found = addons.find_in(vec![a], false, 7, None, true, || Some("tt7".into()));
    assert_eq!(found.streams.len(), 1);
    let stream = &found.streams[0].1[0];
    let shown = format!("{}\n{}\n{}\n{:?}", stream.file, stream.version, stream.pick, stream.magnet);
    assert!(!shown.to_ascii_lowercase().contains("secretkey99"), "the key came back in {shown}");
    assert!(!stream.file.is_empty() && !stream.version.is_empty());
}

#[test]
fn a_huge_stream_answer_is_capped_cut_and_cancelled() {
    let rows: Vec<Value> = (0..MOST_STREAMS * 4).map(|i| json!({
        "name": format!("Release {i} 1080p"), "title": format!("Film {i} 1080p.mkv"), "url": format!("https://cdn.example/{i}")
    })).collect();
    let big = json!({ "streams": rows });
    let read = read_streams_for(&big, "", None);
    assert_eq!(read.len(), MOST_STREAMS, "a large answer was not capped");
    let long = json!({ "streams": [{ "name": "x".repeat(50_000), "title": "y".repeat(50_000), "url": "https://cdn.example/1",
        "behaviorHints": { "filename": "z".repeat(50_000) } }] });
    let cut = read_streams_for(&long, "", None);
    assert_eq!(cut.len(), 1);
    assert!(cut[0].file.chars().count() <= ABOUT_FIELD && cut[0].version.chars().count() <= FIELD, "long display fields were not cut");
    assert!(read_streams_for(&big, "", Some(Instant::now())).is_empty(), "parsing continued past its deadline");
}

#[test]
fn a_home_addons_own_host_works_on_another_port_but_not_cores() {
    let target = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let target_port = target.server_addr().to_ip().unwrap().port();
    let hits = Arc::new(Mutex::new(0usize));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for r in target.incoming_requests() {
            *seen.lock().unwrap() += 1;
            let _ = r.respond(tiny_http::Response::from_string(json!({ "metas": [] }).to_string()));
        }
    });
    let first = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let first_base = format!("http://{}", first.server_addr());
    let to = format!("http://127.0.0.1:{target_port}/catalog/movie/other.json");
    std::thread::spawn(move || {
        for r in first.incoming_requests() {
            let location = tiny_http::Header::from_bytes("Location", to.as_str()).unwrap();
            let _ = r.respond(tiny_http::Response::from_string("").with_status_code(302).with_header(location));
        }
    });
    let a = Addon::new(&format!("{first_base}/a/manifest.json"), "A").unwrap();
    let addons = Addons::default();
    assert_eq!(addons.resource_at(&a, "catalog", "movie", "top", &[]), Ok(json!({ "metas": [] })), "another port on the add-on's own host was refused");
    assert_eq!(*hits.lock().unwrap(), 1);
    crate::api::addons::hold_core_port(target_port);
    let blocked = addons.resource_at(&a, "catalog", "movie", "top2", &[]);
    crate::api::addons::release_core_port(target_port);
    assert!(blocked.is_err(), "a redirect to core's own port was followed");
    assert_eq!(*hits.lock().unwrap(), 1, "core's own port was asked");
}

#[test]
fn proxied_ranges_reuse_one_gated_agent() {
    let target = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let target_base = format!("http://{}", target.server_addr());
    let seen = Arc::new(Mutex::new(0usize));
    let log = seen.clone();
    std::thread::spawn(move || {
        for r in target.incoming_requests() {
            *log.lock().unwrap() += 1;
            let _ = r.respond(tiny_http::Response::from_string("x").with_status_code(206)
                .with_header(tiny_http::Header::from_bytes("Content-Type", "video/mp4").unwrap())
                .with_header(tiny_http::Header::from_bytes("Content-Range", "bytes 0-0/5000000000").unwrap()));
        }
    });
    let url = format!("{target_base}/film");
    let wait_seen = |want: usize| {
        let until = Instant::now() + Duration::from_secs(3);
        while *seen.lock().unwrap() < want && Instant::now() < until { std::thread::sleep(Duration::from_millis(5)); }
        assert!(*seen.lock().unwrap() >= want, "upstream was not asked");
    };
    let addons = Addons::default();
    addons.serve(tiny_http::Request::from(tiny_http::TestRequest::new().with_path("/")), &url, &[]);
    wait_seen(1);
    agent_builds(true);
    addons.serve(tiny_http::Request::from(tiny_http::TestRequest::new().with_path("/")), &url, &[]);
    wait_seen(2);
    assert_eq!(agent_builds(false), 0, "a second proxied range built a new gated agent and connection");
}

#[test]
fn the_real_probe_and_server_drop_sensitive_headers_on_a_redirect() {
    fn film() -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
        tiny_http::Response::from_string("x").with_status_code(206)
            .with_header(tiny_http::Header::from_bytes("Content-Type", "video/mp4").unwrap())
            .with_header(tiny_http::Header::from_bytes("Content-Range", "bytes 0-0/5000000000").unwrap())
    }
    fn headers_of(r: &tiny_http::Request) -> Vec<(String, String)> {
        r.headers().iter().map(|h| (h.field.as_str().as_str().to_ascii_lowercase(), h.value.as_str().to_string())).collect()
    }
    let sensitive = |hs: &[(String, String)]| hs.iter().any(|(k, _)| k == "authorization" || k == "cookie");

    // The real look().
    let target = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let target_base = format!("http://{}", target.server_addr());
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for r in target.incoming_requests() {
            *log.lock().unwrap() = headers_of(&r);
            let _ = r.respond(film());
        }
    });
    let start = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let start_base = format!("http://{}", start.server_addr());
    let to = format!("{target_base}/film");
    std::thread::spawn(move || {
        for r in start.incoming_requests() {
            let location = tiny_http::Header::from_bytes("Location", to.as_str()).unwrap();
            let _ = r.respond(tiny_http::Response::from_string("").with_status_code(302).with_header(location));
        }
    });
    let mut stream = read_streams(&json!({ "streams": [{ "name": "A 1080p", "title": "F.1080p.mkv", "url": format!("{start_base}/start") }] }))[0].clone();
    stream.source = start_base.clone();
    stream.headers = vec![("Authorization".into(), "Bearer secret".into()), ("Cookie".into(), "sid=1".into()), ("Referer".into(), "https://start.example".into())];
    assert!(matches!(look(&stream, Duration::from_secs(5)), Look::Film(_)));
    let got = seen.lock().unwrap().clone();
    assert!(!got.is_empty() && !sensitive(&got), "look() sent credentials to another origin: {got:?}");

    // The real serve().
    let target = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let target_base = format!("http://{}", target.server_addr());
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for r in target.incoming_requests() {
            *log.lock().unwrap() = headers_of(&r);
            let _ = r.respond(film());
        }
    });
    let start = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let start_base = format!("http://{}", start.server_addr());
    let to = format!("{target_base}/film");
    std::thread::spawn(move || {
        for r in start.incoming_requests() {
            let location = tiny_http::Header::from_bytes("Location", to.as_str()).unwrap();
            let _ = r.respond(tiny_http::Response::from_string("").with_status_code(302).with_header(location));
        }
    });
    let request = tiny_http::Request::from(tiny_http::TestRequest::new().with_path("/"));
    let headers = vec![("Authorization".into(), "Bearer secret".into()), ("Cookie".into(), "sid=1".into()), ("Referer".into(), "https://start.example".into())];
    Addons::default().serve(request, &format!("{start_base}/start"), &headers);
    let until = Instant::now() + Duration::from_secs(3);
    while seen.lock().unwrap().is_empty() && Instant::now() < until { std::thread::sleep(Duration::from_millis(5)); }
    let got = seen.lock().unwrap().clone();
    assert!(!got.is_empty() && !sensitive(&got), "serve() sent credentials to another origin: {got:?}");
}
