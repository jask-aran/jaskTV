//! The host's side against a stand-in relay on 127.0.0.1, with a made-up film and a made-up encoder: no ffmpeg needed.
use super::encode::Made;
use super::seal::{self, Head};
use super::session::{due, Msg, Queue, Tracker, AHEAD_MS, QUEUE};
use super::*;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const KEY_HOST: &str = "a-host-key";

/// A film of parts four seconds long; part i is the bytes "part i".
struct Film(usize);

impl Material for Film {
    fn opening(&self) -> Vec<u8> { b"opening".to_vec() }
    fn count(&self) -> usize { self.0 }
    fn span_ms(&self, i: usize) -> (i64, i64) { (i as i64 * 4000, 4000) }
    fn part(&self, i: usize) -> Result<Arc<Vec<u8>>, String> { Ok(Arc::new(format!("part {i}").into_bytes())) }
    fn codec(&self) -> String { "avc1.640028,mp4a.40.2".into() }
    fn shape(&self) -> (u32, u32) { (1920, 1080) }
    fn bps(&self) -> u64 { 6_000_000 }
    fn duration_ms(&self) -> i64 { self.0 as i64 * 4000 }
}

struct Room(Mutex<FeedState>);

impl Room {
    fn at(ms: i64) -> Arc<Room> {
        Arc::new(Room(Mutex::new(FeedState { item: "film-1".into(), gen: 1, title: "A film".into(), playing: false, at_ms: ms, duration_ms: 400_000, ended: false })))
    }
    fn set(&self, f: impl FnOnce(&mut FeedState)) { f(&mut self.0.lock().unwrap()) }
}

impl Feed for Room {
    fn state(&self) -> Option<FeedState> { Some(self.0.lock().unwrap().clone()) }
    fn open(&self) -> Result<Arc<dyn Material>, String> { Ok(Arc::new(Film(100))) }
}

/// Makes "lower renditions" without a program, and counts what it was asked for.
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Vec<Vec<Preset>>>>);

impl Maker for Fake {
    fn make(&mut self, presets: &[Preset], _: &dyn Material, parts: &[Arc<Vec<u8>>]) -> Result<Vec<Made>, String> {
        self.0.lock().unwrap().push(presets.to_vec());
        Ok(presets.iter().map(|p| Made { preset: *p, init: b"low opening".to_vec(), parts: parts.iter().map(|b| [b"low ", &b[..]].concat()).collect() }).collect())
    }
    fn killer(&self) -> Box<dyn Fn() + Send + Sync> { Box::new(|| {}) }
    fn ready(&self, _: bool) -> Result<(), String> { Ok(()) }
}

/// A stand-in relay: says hello, reads the room, says what is wanted, and keeps every binary message of each connection.
/// `drop_after`: the first connection is closed after that many binary messages.
struct Standin {
    addr: String,
    seen: Arc<Mutex<Vec<Vec<Vec<u8>>>>>,
}

fn standin(wanted: &'static str, drop_after: Option<usize>) -> Standin {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("ws://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<Vec<Vec<u8>>>>> = Arc::default();
    let out = seen.clone();
    std::thread::spawn(move || {
        for n in 0.. {
            let Ok((stream, _)) = listener.accept() else { return };
            let Ok(mut ws) = tungstenite::accept(stream) else { continue };
            out.lock().unwrap().push(Vec::new());
            let _ = ws.send(tungstenite::Message::text(r#"{"t":"hello","limits":{}}"#));
            let _ = ws.send(tungstenite::Message::text(format!(r#"{{"t":"wanted","renditions":{wanted}}}"#)));
            let out = out.clone();
            std::thread::spawn(move || {
                let mut got = 0;
                while let Ok(m) = ws.read() {
                    if let tungstenite::Message::Binary(b) = m {
                        out.lock().unwrap()[n].push(b);
                        got += 1;
                        if n == 0 && drop_after == Some(got) {
                            return;
                        }
                    }
                }
            });
        }
    });
    Standin { addr, seen }
}

impl Standin {
    fn wait(&self, what: impl Fn(&[Vec<Vec<u8>>]) -> bool) -> Vec<Vec<Vec<u8>>> {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let now = self.seen.lock().unwrap().clone();
            if what(&now) || Instant::now() > until {
                return now;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn opened(m: &[u8]) -> (Head, Vec<u8>) {
    // The key of a running sending isn't known to the test, so it reads the header and leaves the payload sealed.
    (Head::parse(m).unwrap(), m[28..].to_vec())
}

fn start(feed: Arc<Room>, fake: &Fake, ids: &[&str], at: &Standin) -> Active {
    let a = begin(feed, Box::new(fake.clone()), ids, &at.addr, KEY_HOST, 10, Arc::new(|| 0)).unwrap();
    a
}

fn parts_of(conn: &[Vec<u8>], rendition: u8) -> Vec<Head> {
    conn.iter().map(|m| Head::parse(m).unwrap()).filter(|h| h.kind == seal::PART && h.rendition == rendition).collect()
}

#[test]
fn only_what_is_wanted_is_made_and_it_runs_ten_seconds_ahead() {
    let relay = standin("[0]", None);
    let fake = Fake::default();
    let a = start(Room::at(0), &fake, &["orig", "720"], &relay);
    let seen = relay.wait(|c| c.first().is_some_and(|c| parts_of(c, 0).len() >= 3));
    std::thread::sleep(Duration::from_millis(400));
    let seen2 = relay.seen.lock().unwrap().clone();
    assert!(seen2.len() >= seen.len());
    let conn = &seen2[0];
    let heads = parts_of(conn, 0);
    // Parts begin at 0, 4 and 8 s: the next (12 s) is more than ten seconds beyond the position.
    assert_eq!(heads.iter().map(|h| h.media_ms).collect::<Vec<_>>(), vec![0, 4000, 8000]);
    assert!(heads.iter().all(|h| (h.media_ms as i64) <= AHEAD_MS) && heads.iter().all(|h| h.key));
    assert!(heads.windows(2).all(|w| w[0].seq < w[1].seq && w[0].epoch == w[1].epoch));
    // The opening comes before the first part, and the lower rendition was never asked for.
    assert_eq!(Head::parse(&conn.iter().find(|m| m[0] != seal::STATE).unwrap()).unwrap().kind, seal::INIT);
    assert!(fake.0.lock().unwrap().is_empty());
    assert!(parts_of(conn, 1).is_empty());
    assert!(conn.iter().any(|m| m[0] == seal::STATE));
    drop(a);
}

#[test]
fn a_wanted_lower_rendition_is_made_in_one_run_and_its_opening_goes_first() {
    let relay = standin("[1]", None);
    let fake = Fake::default();
    let a = start(Room::at(0), &fake, &["orig", "720"], &relay);
    let seen = relay.wait(|c| c.first().is_some_and(|c| parts_of(c, 1).len() >= 2));
    let conn = &seen[0];
    assert!(parts_of(conn, 0).is_empty());
    let first = conn.iter().map(|m| Head::parse(m).unwrap()).find(|h| h.kind != seal::STATE).unwrap();
    assert_eq!((first.kind, first.rendition), (seal::INIT, 1));
    let calls = fake.0.lock().unwrap().clone();
    assert!(!calls.is_empty() && calls.iter().all(|c| c == &vec![Preset::P720]));
    drop(a);
}

#[test]
fn a_seek_starts_a_new_epoch_at_the_new_place() {
    let relay = standin("[0]", None);
    let feed = Room::at(0);
    let a = start(feed.clone(), &Fake::default(), &["orig"], &relay);
    relay.wait(|c| c.first().is_some_and(|c| parts_of(c, 0).len() >= 3));
    let before = relay.seen.lock().unwrap()[0].iter().map(|m| Head::parse(m).unwrap().epoch).max().unwrap();
    feed.set(|f| f.at_ms = 200_000);
    let seen = relay.wait(|c| c.first().is_some_and(|c| parts_of(c, 0).iter().any(|h| h.media_ms >= 196_000)));
    let after = parts_of(&seen[0], 0).into_iter().filter(|h| h.media_ms >= 196_000).collect::<Vec<_>>();
    assert!(!after.is_empty() && after.iter().all(|h| h.epoch > before));
    // And an item change does the same.
    feed.set(|f| { f.item = "film-2".into(); f.at_ms = 0; });
    let seen = relay.wait(|c| c.first().is_some_and(|c| parts_of(c, 0).iter().any(|h| h.epoch > after[0].epoch)));
    assert!(parts_of(&seen[0], 0).iter().any(|h| h.epoch > after[0].epoch));
    drop(a);
}

#[test]
fn a_dropped_line_is_made_again_with_a_higher_epoch() {
    let relay = standin("[0]", Some(2));
    let a = start(Room::at(0), &Fake::default(), &["orig"], &relay);
    let seen = relay.wait(|c| c.len() >= 2 && c[1].iter().any(|m| m[0] == seal::PART));
    assert!(seen.len() >= 2, "no second connection");
    let first = seen[0].iter().map(|m| Head::parse(m).unwrap().epoch).max().unwrap();
    let second = seen[1].iter().map(|m| Head::parse(m).unwrap().epoch).min().unwrap();
    assert!(second > first);
    // The new line begins with an opening again.
    assert_eq!(Head::parse(seen[1].iter().find(|m| m[0] != seal::STATE).unwrap()).unwrap().kind, seal::INIT);
    drop(a);
}

#[test]
fn a_full_queue_holds_the_maker_back_and_never_grows() {
    let q = Arc::new(Queue::default());
    q.reset(1);
    let stop = crate::rooms::share::Stop::new();
    let msg = |seq| Msg { rendition: 0, kind: seal::PART, epoch: 1, seq, key: true, media_ms: seq * 4000, len_ms: 4000, body: Arc::new(vec![0; 10]) };
    for i in 0..QUEUE as u64 {
        assert!(q.push(msg(i), &stop));
    }
    let pushed = Arc::new(AtomicUsize::new(0));
    let (q2, stop2, p2) = (q.clone(), stop.clone(), pushed.clone());
    let t = std::thread::spawn(move || {
        let ok = q2.push(msg(9), &stop2);
        p2.fetch_add(1, Ordering::SeqCst);
        ok
    });
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!((pushed.load(Ordering::SeqCst), q.waiting(0)), (0, QUEUE));
    assert_eq!(q.pop(Duration::from_millis(10)).unwrap().seq, 0);
    assert!(t.join().unwrap());
    assert_eq!(q.waiting(0), QUEUE);
    // A new epoch drops what waits, and a push of the old one is turned away.
    q.reset(2);
    assert_eq!(q.waiting(0), 0);
    assert!(!q.push(msg(10), &stop));
}

#[test]
fn pacing_and_epochs_by_made_up_time() {
    assert!(due(10_000, 0) && !due(10_001, 0) && due(70_000, 60_000));
    let mut t = Tracker::default();
    assert!(t.observe(0, 0, true, "a", 1));
    // Playing for 5 s of the clock is 5 s of the film: not a seek.
    assert!(!t.observe(5_000, 5_100, true, "a", 1));
    // Paused, and not moved: not a seek.
    assert!(!t.observe(6_000, 5_300, false, "a", 1));
    assert!(!t.observe(60_000, 5_300, false, "a", 1));
    // A jump is.
    assert!(t.observe(61_000, 100_000, false, "a", 1));
    assert!(!t.observe(62_000, 100_000, false, "a", 1));
    // Another item, or another generation of it, is too.
    assert!(t.observe(63_000, 100_000, false, "b", 1));
    assert!(t.observe(64_000, 100_000, false, "b", 2));
}

#[test]
fn the_refusals_are_in_plain_words() {
    let st = FeedState::default();
    assert!(why_not(false, Some(&st), false).unwrap().contains("Settings"));
    assert!(why_not(true, None, false).unwrap().contains("host"));
    assert!(why_not(true, Some(&st), true).unwrap().contains("Live"));
    assert!(why_not(true, Some(&st), false).is_none());
    let relay = standin("[0]", None);
    let feed = Room::at(0);
    let bad = |ids: &[&str]| begin(feed.clone(), Box::new(Fake::default()), ids, &relay.addr, "k", 1, Arc::new(|| 0)).err();
    assert!(bad(&[]).is_some() && bad(&["orig", "1080", "720", "480"]).is_some() && bad(&["8k"]).is_some() && bad(&["720", "720"]).is_some());
    struct Closed;
    impl Feed for Closed {
        fn state(&self) -> Option<FeedState> { Some(FeedState::default()) }
        fn open(&self) -> Result<Arc<dyn Material>, String> { Err("The provider allows one stream and this app isn't reading this title now.".into()) }
    }
    let e = begin(Arc::new(Closed), Box::new(Fake::default()), &["orig"], &relay.addr, "k", 1, Arc::new(|| 0)).err().unwrap();
    assert!(e.contains("one stream"));
}

#[test]
fn the_link_has_the_key_only_after_the_hash() {
    let key = [9u8; 32];
    let link = build_link("wss://relay.example.test:8443/ignored", "0123456789abcdef0123456789abcdef", &key).unwrap();
    let (before, after) = link.split_once('#').unwrap();
    assert_eq!(before, "https://zedtv.jask-aran.com/watch/");
    use base64::Engine;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key);
    assert_eq!(after, format!("relay.example.test:8443/0123456789abcdef0123456789abcdef/{b64}"));
    assert!(!before.contains(&b64));
    assert_eq!(socket_url("https://r.example.test/"), "wss://r.example.test");
    assert_eq!(socket_url("127.0.0.1:1"), "wss://127.0.0.1:1");
    assert_eq!(socket_url("ws://127.0.0.1:1"), "ws://127.0.0.1:1");
    assert!(build_link("", "r", &key).is_none());
}

/// The real relay server, a real sealing, and a viewer who opens what comes out.
#[test]
fn through_the_real_relay_a_viewer_opens_what_the_host_sent() {
    use zedtv_relay::limits::{hex, Limits};
    use zedtv_relay::server::{serve, Config};
    use sha2::{Digest, Sha256};
    let plans = format!(r#"[{{"name":"t","key_sha256":"{}"}}]"#, hex(&Sha256::digest(KEY_HOST.as_bytes())));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, rx) = tokio::sync::watch::channel(false);
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let limits = Arc::new(Limits::from_json(&plans, None).unwrap());
            serve(listener, Config::new(limits, vec!["https://watch.example.test".into()]), rx).await;
        });
    });
    let fake = Fake::default();
    let a = begin(Room::at(0), Box::new(fake), &["orig"], &format!("ws://{addr}"), KEY_HOST, 10, Arc::new(|| 0)).unwrap();
    // The page takes the room and key from the link's fragment.
    let (room, key) = {
        use base64::Engine;
        let frag = a.link.split_once('#').unwrap().1.to_string();
        let mut it = frag.split('/').skip(1);
        let room = it.next().unwrap().to_string();
        let key: [u8; 32] = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(it.next().unwrap()).unwrap().try_into().unwrap();
        (room, key)
    };
    let mut got = None;
    for _ in 0..100 {
        let s = std::net::TcpStream::connect(addr).unwrap();
        let mut req = tungstenite::client::IntoClientRequest::into_client_request(format!("ws://{addr}/v1/watch/{room}")).unwrap();
        req.headers_mut().insert("origin", "https://watch.example.test".parse().unwrap());
        let Ok((mut ws, _)) = tungstenite::client(req, s) else { std::thread::sleep(Duration::from_millis(50)); continue };
        let first = ws.read().unwrap();
        if first.to_text().is_ok_and(|t| t.contains("unknown")) {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        got = Some(ws);
        break;
    }
    let mut ws = got.expect("the room never opened on the relay");
    let (mut init, mut part) = (None, None);
    let until = Instant::now() + Duration::from_secs(10);
    while part.is_none() && Instant::now() < until {
        if let tungstenite::Message::Binary(b) = ws.read().unwrap() {
            let (h, plain) = seal::open(&key, &b).expect("sealed with the key in the link");
            match h.kind {
                seal::INIT => init = Some(plain),
                seal::PART => part = Some((h, plain)),
                _ => {}
            }
        }
    }
    assert_eq!(init.unwrap(), b"opening");
    let (h, plain) = part.unwrap();
    assert!(h.key && plain.starts_with(b"part "));
    drop(a);
    let _ = stop.send(true);
}

#[test]
fn _opened_helper_is_used() {
    let m = seal::seal(&[1; 32], &Head { kind: seal::PART, rendition: 0, key: true, epoch: 1, seq: 2, media_ms: 3, len_ms: 4 }, b"x");
    assert_eq!(opened(&m).1.len(), 17);
}
