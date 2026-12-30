//! The queue, streams in pieces, and a copy's way to the server, against small servers on this machine.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

fn temp(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("jasktv-flow-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn bytes(n: usize) -> Vec<u8> { (0..n as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect() }

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Serves these by their path, with ranges, `slow` between two bits.
fn serving(files: Vec<(&'static str, Vec<u8>)>, slow: Duration) -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let at = format!("http://{}", server.server_addr().to_ip().unwrap());
    struct Slow(std::io::Cursor<Vec<u8>>, Duration);
    impl Read for Slow {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> { std::thread::sleep(self.1); let n = b.len().min(8_000); self.0.read(&mut b[..n]) }
    }
    std::thread::spawn(move || for r in server.incoming_requests() {
        let found = files.iter().find(|(p, _)| *p == r.url()).map(|(p, b)| (*p, b.clone()));
        std::thread::spawn(move || match found {
            Some((p, b)) => serve_from(r, Path::new(p), b.len() as u64, move |from| Some(Slow(std::io::Cursor::new(b[from as usize..].to_vec()), slow))),
            None => { let _ = r.respond(tiny_http::Response::empty(404)); }
        });
    });
    at
}

fn library(tag: &str) -> Arc<Library> { Arc::new(Library::new(temp(tag))) }
fn started(l: &Arc<Library>) { let l = l.clone(); std::thread::spawn(move || l.run()); }
fn of(l: &Library, id: &str) -> Item { l.items.lock().unwrap().iter().find(|i| i.id == id).cloned().unwrap() }
fn film(title: &str, url: String) -> Value { json!({ "title": title, "year": 2020, "kind": "movie", "tmdb": 7, "url": url }) }

#[test]
fn the_queue_can_be_paused_and_put_in_another_order() {
    let at = serving(vec![("/a.mkv", bytes(1_200_000)), ("/b.mkv", bytes(50_000)), ("/c.mkv", bytes(50_000))], Duration::from_millis(20));
    let l = library("queue");
    let [a, b, c] = ["a", "b", "c"].map(|n| { std::thread::sleep(Duration::from_millis(2)); l.add(&film(n, format!("{at}/{n}.mkv"))).unwrap() });
    assert!(l.first(&c) && l.pause(&b));
    let order: Vec<String> = l.rows(10).0.iter().map(|i| i["title"].as_str().unwrap().to_string()).collect();
    assert_eq!(order, ["c", "a", "b"]);
    started(&l);
    until("a is on", || of(&l, &a).state == "running" && of(&l, &a).got > 0);
    assert_eq!((of(&l, &c).state.as_str(), of(&l, &b).state.as_str()), ("done", "paused"));
    assert!(l.pause(&a));
    std::thread::sleep(Duration::from_millis(900));
    let here = std::fs::metadata(filing::part_of(&l.place(&of(&l, &a)))).unwrap().len();
    assert!(of(&l, &a).state == "paused" && here < 1_200_000, "it stops, and what came stays");
    assert!(!l.resume(&c) && l.resume(&a) && l.resume(&b));
    until("all are here", || of(&l, &a).state == "done" && of(&l, &b).state == "done");
    assert!(std::fs::read(l.place(&of(&l, &a))).unwrap() == bytes(1_200_000));
    assert_eq!(of(&l, &a).file, "Movies/a (2020)/a (2020).mkv");
    // Its file goes: it is said, and downloading it again starts anew.
    std::fs::remove_file(l.place(&of(&l, &a))).unwrap();
    assert!(l.look_for_files() && of(&l, &a).missing.as_deref() == Some("gone"));
    l.add(&film("a", format!("{at}/a.mkv"))).unwrap();
    until("it is here again", || of(&l, &a).state == "done");
    // The same by its button in the list.
    std::fs::remove_file(l.place(&of(&l, &a))).unwrap();
    assert!(!l.retry(&a) && l.look_for_files() && l.retry(&a));
    until("it is here once more", || of(&l, &a).state == "done" && of(&l, &a).missing.is_none());
    let _ = std::fs::remove_dir_all(l.dir());
}

#[test]
fn mobile_data_and_a_missing_drive_make_it_wait() {
    static MOBILE: AtomicBool = AtomicBool::new(true);
    let at = serving(vec![("/a.mkv", bytes(50_000))], Duration::ZERO);
    let l = library("mobile");
    *l.on_mobile.lock().unwrap() = || MOBILE.load(Ordering::SeqCst);
    let a = l.add(&film("a", format!("{at}/a.mkv"))).unwrap();
    started(&l);
    until("it waits for Wi-Fi", || of(&l, &a).waiting.as_deref() == Some("mobile"));
    let drive = temp("drive");
    l.choose(|c| (c.mobile, c.dir) = (true, drive.to_string_lossy().into_owned()));
    until("it waits for the drive", || of(&l, &a).waiting.as_deref() == Some("folder"));
    assert!(!drive.exists(), "it isn't made up");
    std::fs::create_dir_all(&drive).unwrap();
    until("it is saved", || of(&l, &a).state == "done");
    assert!(drive.join("Movies").join("a (2020)").join("a (2020).mkv").is_file());
    assert_eq!(Library::new(l.dir().clone()).choices(), l.choices(), "kept for the next start");
    let _ = (std::fs::remove_dir_all(l.dir()), std::fs::remove_dir_all(drive));
}

#[test]
fn a_stream_in_pieces_becomes_one_file() {
    let list = b"#EXTM3U\n#EXTINF:4,\n1.ts\n#EXTINF:4,\n2.ts\n#EXTINF:4,\n3.ts\n#EXT-X-ENDLIST\n".to_vec();
    let master = b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9\nin/list.m3u8\n".to_vec();
    let all = bytes(150_000);
    let at = serving(vec![("/x.m3u8", master), ("/in/list.m3u8", list), ("/in/1.ts", all[..50_000].to_vec()), ("/in/2.ts", all[50_000..90_000].to_vec()), ("/in/3.ts", all[90_000..].to_vec())], Duration::from_millis(30));
    let l = library("pieces");
    let a = l.add(&film("a", format!("{at}/x.m3u8"))).unwrap();
    started(&l);
    until("one is here", || of(&l, &a).pieces.is_some_and(|(n, _)| n >= 1));
    l.pause(&a);
    std::thread::sleep(Duration::from_millis(900));
    l.resume(&a);
    until("it is saved", || of(&l, &a).state == "done");
    assert!(of(&l, &a).file.ends_with(".ts") && std::fs::read(l.place(&of(&l, &a))).unwrap() == all);
    let sealed = serving(vec![("/x.m3u8", b"#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:4,\n1.ts\n#EXT-X-ENDLIST\n".to_vec())], Duration::ZERO);
    let b = l.add(&film("b", format!("{sealed}/x.m3u8"))).unwrap();
    until("it is refused", || of(&l, &b).state == "failed");
    assert!(of(&l, &b).error.unwrap().contains("protected"));
    let _ = std::fs::remove_dir_all(l.dir());
}

#[test]
fn its_address_is_asked_for_anew() {
    let at = serving(vec![("/new.mkv", bytes(50_000))], Duration::ZERO);
    let l = library("address");
    *l.address.lock().unwrap() = Some(Box::new(move |_| Some((format!("{at}/new.mkv"), None))));
    let mut b = film("a", "http://127.0.0.1:9/old.mkv".into());
    b["key"] = json!("add|x");
    let a = l.add(&b).unwrap();
    started(&l);
    until("it is saved", || of(&l, &a).state == "done");
    let _ = std::fs::remove_dir_all(l.dir());
}

/// A media server that takes copies. `breaks`: how many parts it hangs up on.
fn server(l: Arc<Library>, breaks: usize) -> String {
    let s = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let at = format!("http://{}", s.server_addr().to_ip().unwrap());
    std::thread::spawn(move || {
        let mut broken = 0;
        for mut r in s.incoming_requests() {
            let url = r.url().to_string();
            let mut body = Vec::new();
            r.as_reader().read_to_end(&mut body).unwrap();
            let (path, q) = url.split_once('?').unwrap_or((&url, ""));
            if q.starts_with("at=") && !q.ends_with("=0") && broken < breaks { broken += 1; let _ = r.respond(tiny_http::Response::empty(503)); continue; }
            let query = q.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
            let rest: Vec<&str> = path.trim_start_matches("/api/receive").split('/').filter(|p| !p.is_empty()).collect();
            let (code, v) = l.receive(&rest, &query, &body);
            let _ = r.respond(tiny_http::Response::from_string(v.to_string()).with_status_code(code));
        }
    });
    at
}

/// A phone with one finished film and its subtitles, and the server it knows.
fn phone(to: String) -> (Arc<Library>, String) {
    let at = serving(vec![("/a.mkv", bytes(220_000))], Duration::ZERO);
    let l = library("phone");
    *l.servers.lock().unwrap() = Some(Box::new(move || (vec![ServerPlace { base: to.clone(), secret: "s".into(), name: "DESKTOP".into() }], ("phone1".into(), "Phone".into()))));
    let a = l.add(&film("a", format!("{at}/a.mkv"))).unwrap();
    started(&l);
    until("the phone has it", || of(&l, &a).state == "done");
    std::fs::write(l.place(&of(&l, &a)).with_file_name("a (2020).en.srt"), b"1\n").unwrap();
    let s = l.clone();
    std::thread::spawn(move || s.send_all());
    (l, a)
}

#[test]
fn a_copy_goes_to_the_server_whole_and_only_a_move_takes_it_away() {
    let pc = library("pc");
    // Somebody's own film of that name is there.
    let own = pc.dir().join("Movies/a (2020)/a (2020).mkv");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, b"mine").unwrap();
    let (l, a) = phone(server(pc.clone(), 2));
    l.send(&a, false).unwrap();
    until("it is there", || of(&l, &a).copying.is_some_and(|c| c.state == "done"));
    let there = pc.items.lock().unwrap()[0].clone();
    assert_eq!((there.state.as_str(), there.from.as_deref(), there.file.as_str()), ("done", Some("Phone"), "Movies/a (2020)/a (2020) - 2.mkv"));
    assert!(std::fs::read(pc.place(&there)).unwrap() == bytes(220_000) && std::fs::read(&own).unwrap() == b"mine");
    assert!(pc.place(&there).with_file_name("a (2020) - 2.en.srt").is_file());
    let here = l.place(&of(&l, &a));
    assert!(here.is_file(), "a copy leaves the one here");
    l.send(&a, true).unwrap();
    until("it is gone from the phone", || l.items.lock().unwrap().is_empty());
    assert!(!here.exists() && pc.items.lock().unwrap().len() == 1, "it was there already: not sent twice");
    let _ = (std::fs::remove_dir_all(l.dir()), std::fs::remove_dir_all(pc.dir()));
}

#[test]
fn what_arrives_wrong_is_never_kept_nor_the_one_here_deleted() {
    let pc = library("pc");
    let ask = |rest: &[&str], q: &[(&str, &str)], body: &[u8]| pc.receive(rest, &q.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body);
    let film = json!({ "origin": "phone1:x", "from": "Phone", "size": 10, "ext": "mkv", "title": "../../b", "kind": "movie" }).to_string();
    let id = ask(&[], &[], film.as_bytes()).1["id"].as_str().unwrap().to_string();
    assert_eq!(ask(&[&id], &[("at", "0")], b"01234").1["have"], 5);
    assert_eq!(ask(&[&id], &[("at", "0")], b"01234"), (409, json!({ "have": 5 })), "the same part again");
    assert_eq!(ask(&[&id], &[("at", "5")], b"5678901").0, 400, "more than there is");
    assert_eq!(ask(&[], &[], film.as_bytes()).1, json!({ "id": id, "have": 5 }), "after a break it goes on");
    assert!(ask(&[&id, "end"], &[("sha256", &"0".repeat(64)), ("size", "10")], b"").1["error"].is_string(), "not all of it");
    assert_eq!(ask(&[&id], &[("at", "5")], b"56789").1["have"], 10);
    assert_eq!(ask(&[&id, "words"], &[("name", "/../x.srt")], b"x").0, 400);
    let last = std::sync::Mutex::new(Value::Null);
    until("it is looked at", || { let v = ask(&[&id, "end"], &[("sha256", &"0".repeat(64)), ("size", "10")], b"").1; let over = v["checking"] != true; *last.lock().unwrap() = v; over });
    assert!(last.into_inner().unwrap()["error"].as_str().unwrap().contains("isn’t the same"));
    let i = of(&pc, &id);
    assert!(i.state == "incoming" && !pc.place(&i).exists() && pc.place(&i).starts_with(pc.dir().join("Movies")));
    for (what, code) in [(json!({ "origin": "p:1", "size": 5, "ext": "exe", "title": "x" }), 400), (json!({ "origin": "p:1", "size": u64::MAX / 2, "ext": "mkv", "title": "x" }), 507), (json!({ "title": "x" }), 400)] {
        assert_eq!(ask(&[], &[], what.to_string().as_bytes()).0, code, "{what}");
    }
    let _ = std::fs::remove_dir_all(pc.dir());
}
