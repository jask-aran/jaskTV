//! The relay over real sockets on 127.0.0.1 (port 0). Nothing here depends on exact timing: the host waits for what the
//! relay tells it, or for what a viewer has really received, before it goes on.
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Barrier};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use zedtv_relay::limits::{hex, Limits};
use zedtv_relay::server::{serve, Config};
use zedtv_relay::wire::{Header, Kind};

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

const ORIGIN: &str = "https://watch.example.test";
const KEY: &str = "test-host-key-one";
const ROOM: &str = "0123456789abcdef0123456789abcdef";
const WAIT: Duration = Duration::from_secs(15);

struct Relay {
    addr: SocketAddr,
    _stop: watch::Sender<bool>,
}

fn plans(max_rooms: u32, max_viewers: u32) -> String {
    format!(
        r#"[{{"name":"t","key_sha256":"{}","max_rooms":{max_rooms},"max_viewers":{max_viewers},"max_bps_in":0,"max_bps_out":0,"gb_a_month":0}}]"#,
        hex(&Sha256::digest(KEY.as_bytes()))
    )
}

async fn start(plans: String, tweak: impl FnOnce(&mut Config)) -> Relay {
    let limits = Arc::new(Limits::from_json(&plans, None).unwrap());
    let mut cfg = Config::new(limits, vec![ORIGIN.to_string()]);
    tweak(&mut cfg);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, rx) = watch::channel(false);
    tokio::spawn(serve(listener, cfg, rx));
    Relay { addr, _stop: stop }
}

async fn connect(addr: SocketAddr, path: &str, headers: &[(&str, &str)]) -> Result<Client, Error> {
    let mut req = format!("ws://{addr}{path}").into_client_request()?;
    for (k, v) in headers {
        req.headers_mut().insert(HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
    }
    let (ws, _) = connect_async(req).await?;
    Ok(ws)
}

async fn watcher(addr: SocketAddr, room: &str) -> Result<Client, Error> {
    connect(addr, &format!("/v1/watch/{room}"), &[("origin", ORIGIN)]).await
}

enum Got {
    Json(Value),
    Bin(Vec<u8>),
}

/// The next data message, or None when the connection is over.
async fn got(ws: &mut Client) -> Option<Got> {
    loop {
        match timeout(WAIT, ws.next()).await.expect("timed out waiting for a message") {
            None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return None,
            Some(Ok(Message::Text(t))) => return Some(Got::Json(serde_json::from_str(t.as_str()).unwrap())),
            Some(Ok(Message::Binary(b))) => return Some(Got::Bin(b.to_vec())),
            Some(Ok(_)) => continue,
        }
    }
}

/// The next control message whose `t` is `t`.
async fn json_t(ws: &mut Client, t: &str) -> Value {
    loop {
        match got(ws).await {
            Some(Got::Json(v)) if v["t"] == t => return v,
            Some(_) => continue,
            None => panic!("connection ended while waiting for {t}"),
        }
    }
}

fn msg(kind: Kind, epoch: u32, seq: u64, key: bool, size: usize) -> Vec<u8> {
    Header { kind, rendition: 0, flags: u8::from(key), epoch, seq, media_ms: seq * 1000, len_ms: 1000 }.build(&vec![seq as u8; size]).to_vec()
}

fn open_msg(room: &str) -> String {
    json!({"t":"open","room":room,"renditions":[{"bps":2000000,"w":1280,"h":720,"codec":"test"}],"live":true}).to_string()
}

/// A host connected and opened; returns once the relay has registered the room.
async fn open_host(addr: SocketAddr, room: &str) -> Client {
    let mut ws = connect(addr, "/v1/host", &[("authorization", &format!("Bearer {KEY}"))]).await.unwrap();
    json_t(&mut ws, "hello").await;
    ws.send(Message::text(open_msg(room))).await.unwrap();
    json_t(&mut ws, "wanted").await;
    ws
}

async fn send_bin(ws: &mut Client, v: Vec<u8>) {
    ws.send(Message::binary(v)).await.unwrap();
}

async fn wait_wanted(host: &mut Client, want: Vec<u64>) {
    loop {
        let v = json_t(host, "wanted").await;
        let got: Vec<u64> = v["renditions"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect();
        if got == want {
            return;
        }
    }
}

fn parsed(b: &[u8]) -> Header {
    Header::parse(b).unwrap()
}

#[tokio::test]
async fn wrong_keys_origins_and_paths_are_refused() {
    let r = start(plans(5, 0), |_| {}).await;
    assert!(connect(r.addr, "/v1/host", &[]).await.is_err());
    assert!(connect(r.addr, "/v1/host", &[("authorization", "Bearer nope")]).await.is_err());
    assert!(connect(r.addr, "/v1/host", &[("authorization", KEY)]).await.is_err());
    assert!(connect(r.addr, &format!("/v1/watch/{ROOM}"), &[]).await.is_err());
    assert!(connect(r.addr, &format!("/v1/watch/{ROOM}"), &[("origin", "https://evil.example.test")]).await.is_err());
    assert!(connect(r.addr, "/v1/watch/short", &[("origin", ORIGIN)]).await.is_err());
    assert!(connect(r.addr, "/v1/elsewhere", &[("origin", ORIGIN)]).await.is_err());
    // A good host is let in.
    let _ = open_host(r.addr, ROOM).await;
    // An unknown room is said to be unknown.
    let mut v = watcher(r.addr, "ffffffffffffffffffffffffffffffff").await.unwrap();
    assert_eq!(json_t(&mut v, "gone").await["why"], "unknown");
}

#[tokio::test]
async fn health_answers_plain_http() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let r = start(plans(5, 0), |_| {}).await;
    let mut s = TcpStream::connect(r.addr).await.unwrap();
    s.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut out = String::new();
    timeout(WAIT, s.read_to_string(&mut out)).await.unwrap().unwrap();
    assert!(out.starts_with("HTTP/1.1 200"));
    assert!(out.contains(r#""ok":true"#));
}

#[tokio::test]
async fn a_viewer_gets_room_init_and_parts_in_order() {
    let r = start(plans(5, 0), |_| {}).await;
    let mut host = open_host(r.addr, ROOM).await;
    let mut v = watcher(r.addr, ROOM).await.unwrap();
    // The viewer is the first and only one, on the lowest (here the only) rendition.
    wait_wanted(&mut host, vec![0]).await;
    send_bin(&mut host, msg(Kind::Init, 1, 0, false, 10)).await;
    for s in 0..6 {
        send_bin(&mut host, msg(Kind::Part, 1, s, s % 2 == 0, 100)).await;
    }
    let mut order = Vec::new();
    let mut saw_room = false;
    while let Some(m) = got(&mut v).await {
        match m {
            Got::Json(j) if j["t"] == "room" => saw_room = true,
            Got::Json(_) => {}
            Got::Bin(b) => {
                let h = parsed(&b);
                order.push((h.kind, h.seq, h.key()));
                if h.kind == Kind::Part && h.seq == 5 {
                    break;
                }
            }
        }
    }
    assert!(saw_room);
    assert_eq!(order[0].0, Kind::Init);
    // Parts begin on a key frame and only go forward.
    let parts: Vec<_> = order.iter().filter(|o| o.0 == Kind::Part).collect();
    assert!(parts[0].2);
    assert!(parts.windows(2).all(|w| w[0].1 < w[1].1));
}

#[tokio::test]
async fn a_late_joiner_starts_on_a_key_frame() {
    let r = start(plans(5, 0), |_| {}).await;
    let mut host = open_host(r.addr, ROOM).await;
    send_bin(&mut host, msg(Kind::Init, 1, 0, false, 10)).await;
    for s in 0..10 {
        send_bin(&mut host, msg(Kind::Part, 1, s, s % 5 == 0, 100)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut v = watcher(r.addr, ROOM).await.unwrap();
    let mut first = None;
    let mut last = 0;
    while let Some(m) = got(&mut v).await {
        if let Got::Bin(b) = m {
            let h = parsed(&b);
            if h.kind == Kind::Part {
                first.get_or_insert((h.seq, h.key()));
                last = h.seq;
                if h.seq == 9 {
                    break;
                }
            }
        }
    }
    let (seq, key) = first.unwrap();
    assert!(key && seq % 5 == 0);
    assert_eq!(last, 9);
}

#[tokio::test]
async fn a_new_epoch_restarts_viewers_from_its_init() {
    let r = start(plans(5, 0), |_| {}).await;
    let mut host = open_host(r.addr, ROOM).await;
    let mut v = watcher(r.addr, ROOM).await.unwrap();
    wait_wanted(&mut host, vec![0]).await;
    send_bin(&mut host, msg(Kind::Init, 1, 0, false, 10)).await;
    send_bin(&mut host, msg(Kind::Part, 1, 0, true, 100)).await;
    send_bin(&mut host, msg(Kind::Init, 2, 0, false, 10)).await;
    send_bin(&mut host, msg(Kind::Part, 2, 0, true, 100)).await;
    let mut seen_init2 = false;
    let mut seen_part2 = false;
    let mut seen_epoch2 = false;
    while let Some(m) = got(&mut v).await {
        if let Got::Bin(b) = m {
            let h = parsed(&b);
            if h.epoch == 2 {
                seen_epoch2 = true;
                match h.kind {
                    Kind::Init => seen_init2 = true,
                    Kind::Part => {
                        assert!(seen_init2, "a part of the new epoch before its INIT");
                        seen_part2 = true;
                    }
                    _ => {}
                }
            } else {
                assert!(!seen_epoch2, "old epoch after the new one");
            }
            if seen_part2 {
                break;
            }
        }
    }
    assert!(seen_part2);
}

#[tokio::test]
async fn a_slow_viewer_skips_and_a_fast_one_gets_every_part() {
    const PARTS: u64 = 80;
    const SIZE: usize = 1 << 20;
    let r = start(plans(5, 0), |c| c.room.max_bytes = 16 << 20).await;
    let mut host = open_host(r.addr, ROOM).await;
    let mut fast = watcher(r.addr, ROOM).await.unwrap();
    // This one connects and then reads nothing until the host has finished.
    let mut slow = watcher(r.addr, ROOM).await.unwrap();
    loop {
        if json_t(&mut host, "viewers").await["n"] == 2 {
            break;
        }
    }
    send_bin(&mut host, msg(Kind::Init, 1, 0, false, 10)).await;
    send_bin(&mut host, msg(Kind::Part, 1, 0, true, SIZE)).await;
    // The fast viewer has part 0, so it is in the ring from its start.
    let mut fast_seqs = Vec::new();
    loop {
        match got(&mut fast).await {
            Some(Got::Bin(b)) if parsed(&b).kind == Kind::Part => {
                fast_seqs.push(parsed(&b).seq);
                break;
            }
            Some(_) => {}
            None => panic!("the fast viewer was disconnected"),
        }
    }
    let reader = tokio::spawn(async move {
        while let Some(m) = got(&mut fast).await {
            if let Got::Bin(b) = m {
                let h = parsed(&b);
                fast_seqs.push(h.seq);
                if h.seq == PARTS - 1 {
                    break;
                }
            }
        }
        fast_seqs
    });
    for s in 1..PARTS {
        send_bin(&mut host, msg(Kind::Part, 1, s, true, SIZE)).await;
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    let fast_seqs = reader.await.unwrap();
    assert_eq!(fast_seqs, (0..PARTS).collect::<Vec<_>>());
    // Now the slow one reads: it jumps forward, never goes back, and ends on the newest part.
    let mut slow_seqs = Vec::new();
    while let Some(m) = got(&mut slow).await {
        if let Got::Bin(b) = m {
            let h = parsed(&b);
            if h.kind == Kind::Part {
                slow_seqs.push(h.seq);
                if h.seq == PARTS - 1 {
                    break;
                }
            }
        }
    }
    assert!(slow_seqs.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(*slow_seqs.last().unwrap(), PARTS - 1);
    assert!((slow_seqs.len() as u64) < PARTS, "the slow viewer should have skipped some parts");
}

#[tokio::test]
async fn a_host_that_reconnects_keeps_its_viewers() {
    let r = start(plans(5, 0), |_| {}).await;
    let mut a = open_host(r.addr, ROOM).await;
    let mut v = watcher(r.addr, ROOM).await.unwrap();
    wait_wanted(&mut a, vec![0]).await;
    send_bin(&mut a, msg(Kind::Init, 1, 0, false, 10)).await;
    send_bin(&mut a, msg(Kind::Part, 1, 0, true, 100)).await;
    loop {
        match got(&mut v).await {
            Some(Got::Bin(b)) if parsed(&b).kind == Kind::Part => break,
            Some(_) => {}
            None => panic!("the viewer was disconnected"),
        }
    }
    // The host's line drops; it comes back with the same key and room. The viewer was never disconnected.
    drop(a);
    let mut b = connect(r.addr, "/v1/host", &[("authorization", &format!("Bearer {KEY}"))]).await.unwrap();
    json_t(&mut b, "hello").await;
    b.send(Message::text(open_msg(ROOM))).await.unwrap();
    // The new host is told what is still watched.
    wait_wanted(&mut b, vec![0]).await;
    send_bin(&mut b, msg(Kind::Init, 1, 0, false, 10)).await;
    send_bin(&mut b, msg(Kind::Part, 1, 1, true, 100)).await;
    send_bin(&mut b, msg(Kind::Part, 1, 2, true, 100)).await;
    loop {
        match got(&mut v).await {
            Some(Got::Bin(b)) => {
                let h = parsed(&b);
                if h.kind == Kind::Part && h.seq >= 1 {
                    break;
                }
            }
            Some(Got::Json(j)) => assert_ne!(j["t"], "gone"),
            None => panic!("the viewer was disconnected"),
        }
    }
}

#[tokio::test]
async fn closing_the_room_tells_viewers_it_ended() {
    let r = start(plans(5, 0), |_| {}).await;
    let mut host = open_host(r.addr, ROOM).await;
    let mut v = watcher(r.addr, ROOM).await.unwrap();
    wait_wanted(&mut host, vec![0]).await;
    send_bin(&mut host, msg(Kind::Init, 1, 0, false, 10)).await;
    send_bin(&mut host, msg(Kind::Part, 1, 0, true, 100)).await;
    host.send(Message::text(json!({"t":"close"}).to_string())).await.unwrap();
    assert_eq!(json_t(&mut v, "gone").await["why"], "ended");
}

#[tokio::test]
async fn limits_are_kept() {
    let r = start(plans(1, 1), |_| {}).await;
    let mut host = open_host(r.addr, ROOM).await;
    // A second room on a plan of one room is refused.
    let mut other = connect(r.addr, "/v1/host", &[("authorization", &format!("Bearer {KEY}"))]).await.unwrap();
    json_t(&mut other, "hello").await;
    other.send(Message::text(open_msg("abcdefabcdefabcdefabcdefabcdefab"))).await.unwrap();
    assert_eq!(json_t(&mut other, "refused").await["why"], "rooms");
    // A second viewer on a plan of one viewer is told the room is full.
    let mut first = watcher(r.addr, ROOM).await.unwrap();
    json_t(&mut first, "room").await;
    let mut second = watcher(r.addr, ROOM).await.unwrap();
    assert_eq!(json_t(&mut second, "gone").await["why"], "full");
    assert!(got(&mut second).await.is_none());
    // The first one still works.
    wait_wanted(&mut host, vec![0]).await;
}

#[tokio::test]
async fn a_host_message_that_is_not_a_header_ends_the_host_not_the_relay() {
    let r = start(plans(5, 0), |_| {}).await;
    let mut host = open_host(r.addr, ROOM).await;
    send_bin(&mut host, b"not a header".to_vec()).await;
    // The relay is still there for others.
    let mut v = watcher(r.addr, ROOM).await.unwrap();
    json_t(&mut v, "room").await;
}

#[tokio::test]
async fn two_hundred_viewers_get_identical_bytes() {
    const N: usize = 200;
    let r = start(plans(5, 0), |c| c.max_per_addr = 1000).await;
    let mut host = open_host(r.addr, ROOM).await;
    let gate = Arc::new(Barrier::new(N + 1));
    let mut tasks = Vec::new();
    for _ in 0..N {
        let (addr, gate) = (r.addr, gate.clone());
        tasks.push(tokio::spawn(async move {
            let mut v = watcher(addr, ROOM).await.unwrap();
            json_t(&mut v, "room").await;
            let mut bins: Vec<Vec<u8>> = Vec::new();
            let mut held = false;
            while let Some(m) = got(&mut v).await {
                if let Got::Bin(b) = m {
                    let h = parsed(&b);
                    bins.push(b);
                    if h.kind == Kind::Part && h.seq == 0 && !held {
                        held = true;
                        gate.wait().await;
                    }
                    if h.kind == Kind::Part && h.seq == 5 {
                        break;
                    }
                }
            }
            bins
        }));
    }
    loop {
        if json_t(&mut host, "viewers").await["n"] == N {
            break;
        }
    }
    let init = msg(Kind::Init, 1, 0, false, 64);
    let parts: Vec<Vec<u8>> = (0..6).map(|s| msg(Kind::Part, 1, s, true, 5000)).collect();
    send_bin(&mut host, init.clone()).await;
    send_bin(&mut host, parts[0].clone()).await;
    // Every viewer has part 0 before the rest are sent, so all start at the same place.
    gate.wait().await;
    for p in &parts[1..] {
        send_bin(&mut host, p.clone()).await;
    }
    let mut want = vec![init];
    want.extend(parts);
    for t in tasks {
        assert_eq!(t.await.unwrap(), want);
    }
}
