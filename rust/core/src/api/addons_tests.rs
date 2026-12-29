use super::*;

fn key(text: &str) -> Key {
    Key::parse(text).expect(text)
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
fn only_an_addon_with_streams_is_taken() {
    assert_eq!(named(&json!({ "id": "x", "name": " Good ", "resources": ["catalog", "stream"] })).as_deref(), Ok("Good"));
    assert_eq!(named(&json!({ "id": "x", "name": "Good", "resources": [{ "name": "stream", "types": ["movie"] }] })).as_deref(), Ok("Good"));
    assert!(named(&json!({ "id": "x", "name": "Lists", "resources": ["catalog", "meta"] })).unwrap_err().contains("Lists has no streams"));
    assert!(named(&json!({ "hello": 1 })).is_err());
    assert!(named(&Value::Null).is_err());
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
    let found = [(Addon { id: "a".into(), name: "A".into(), base: String::new(), query: String::new(), manifest: String::new() }, Arc::new(streams.to_vec()))];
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
    let at = |path: &str| Stream { url: Some(format!("{base}{path}")), ..Default::default() };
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
    let open = |k: &Key| addons.open(vec![one.clone()], k, None, true, &|| None, &look).map(|x| x.0);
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
    assert_eq!(fresh.open(vec![one.clone()], &chosen, None, false, &|| None, &look).map(|x| x.0).as_deref(), Some("https://x/2"), "another device gets the add-on's own address");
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
            log.lock().unwrap().push(r.url().to_string());
            let n = log.lock().unwrap().len();
            let _ = r.respond(tiny_http::Response::from_string(answer(&format!("n{n}")).to_string()).with_status_code(status));
        }
    });
    (base, asked)
}

#[test]
fn addons_are_asked_once_and_a_broken_one_hides_nothing() {
    let (good, asked) = fake(200);
    let (broken, _) = fake(500);
    let (none, _) = fake(404);
    let all = || [(&good, "Good"), (&broken, "Broken"), (&none, "None")].iter().map(|(b, n)| Addon::new(&format!("{b}/k/manifest.json?t=1"), n).unwrap()).collect::<Vec<_>>();
    let addons = Addons::default();
    let find = |ask: bool| addons.find_in(all(), true, 7, Some((1, 2)), ask, || Some("tt77".into()));
    let before = find(false);
    assert!(!before.whole && before.streams.is_empty(), "nothing is asked unless wanted");
    let found = find(true);
    assert_eq!(found.streams.iter().map(|(a, s)| (a.name.as_str(), s.len())).collect::<Vec<_>>(), [("Good", 4), ("None", 0)]);
    assert_eq!(found.silent, ["Broken"]);
    assert_eq!(*asked.lock().unwrap(), ["/k/stream/series/tt77:1:2.json?t=1"]);
    assert_eq!(find(true).streams[0].1[0].url.as_deref(), Some("https://d.example/n1/1"), "its answer is kept");
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert!(addons.find_in(all(), false, 7, None, true, || None).streams.is_empty(), "without an IMDb id there is nothing to ask");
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
