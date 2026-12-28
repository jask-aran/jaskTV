//! Finding who has a torrent: its trackers, over HTTP and UDP, and the DHT, which needs none. All are asked at the same
//! moment, and whoever turns up is passed on at once.
use crate::bencode::{read, Ben};
use crate::meta::Hash;
use crate::wire::compact;
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Ask { pub hash: Hash, pub me: [u8; 20], pub left: u64, pub got: u64, pub trackers: Vec<String>, pub private: bool, /// DHT nodes that answered before.
    pub nodes: Arc<Mutex<Vec<SocketAddrV4>>>, pub dht: bool }

type Tell = Arc<dyn Fn(Vec<SocketAddr>) + Send + Sync>;

/// They take connections from nobody, so the port says nothing; trackers want one all the same.
const PORT: u16 = 6881;

pub fn look(ask: Ask, tell: Tell) {
    let start = |name: &str, f: Box<dyn FnOnce() + Send>| { let _ = std::thread::Builder::new().name(name.into()).stack_size(256 << 10).spawn(f); };
    let (udp, web): (Vec<String>, Vec<String>) = ask.trackers.iter().filter(|t| t.starts_with("udp://") || t.starts_with("http")).cloned().partition(|t| t.starts_with("udp://"));
    for t in web.into_iter().take(12) {
        let (ask, tell) = (ask.clone(), tell.clone());
        start("tracker", Box::new(move || if let Some(p) = over_http(&ask, &t) { tell(p) }));
    }
    if !udp.is_empty() { let (ask, tell) = (ask.clone(), tell.clone()); start("trackers", Box::new(move || { over_udp(&ask, udp, &tell); })); }
    if ask.dht && !ask.private { start("dht", Box::new(move || { dht(&ask, &tell); })); }
}

fn over_http(a: &Ask, tracker: &str) -> Option<Vec<SocketAddr>> {
    // https trackers need the big stack the caller doesn't have: ureq's handshake is deep, so it gets a thread of its own.
    let esc = |b: &[u8]| b.iter().map(|b| if b.is_ascii_alphanumeric() { char::from(*b).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    let url = format!("{tracker}{}info_hash={}&peer_id={}&port={PORT}&uploaded=0&downloaded={}&left={}&compact=1&numwant=200&event=started", if tracker.contains('?') { '&' } else { '?' }, esc(&a.hash), esc(&a.me), a.got, a.left);
    let body = std::thread::Builder::new().stack_size(2 << 20).spawn(move || {
        let r = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(6)).timeout(Duration::from_secs(12)).build().get(&url).call().ok()?;
        let mut b = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(r.into_reader(), 1 << 20), &mut b).ok()?;
        Some(b)
    }).ok()?.join().ok()??;
    let (d, _) = read(&body)?;
    let mut all = match d.get("peers")? {
        Ben::Text(t) => compact(t, false),
        Ben::List(l) => l.iter().filter_map(|p| Some(SocketAddr::new(p.get("ip")?.string()?.parse().ok()?, u16::try_from(p.get("port")?.int()?).ok()?))).collect(),
        _ => vec![],
    };
    if let Some(t) = d.get("peers6").and_then(Ben::text) { all.extend(compact(t, true)); }
    Some(all)
}

/// BEP 15: a hello that proves the address, then the question.
fn over_udp(a: &Ask, trackers: Vec<String>, tell: &Tell) -> Option<()> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.set_read_timeout(Some(Duration::from_millis(100))).ok()?;
    let (tx, names) = std::sync::mpsc::channel();
    for t in trackers.into_iter().take(30) {
        let tx = tx.clone();
        let host = t.trim_start_matches("udp://").split('/').next().unwrap_or("").to_string();
        let _ = std::thread::Builder::new().stack_size(256 << 10).spawn(move || if let Some(at) = host.to_socket_addrs().ok().and_then(|mut l| l.find(SocketAddr::is_ipv4)) { let _ = tx.send(at); });
    }
    drop(tx);
    let base = u32::from_be_bytes(random::<4>());
    let hello = |n: u32| { let mut o = 0x41727101980u64.to_be_bytes().to_vec(); o.extend(0u32.to_be_bytes()); o.extend(n.to_be_bytes()); o };
    // By the number each question has: where it went, whether it was the hello, and when.
    let mut out: HashMap<u32, (SocketAddr, bool, Instant, u8)> = HashMap::new();
    let (mut asked, mut n, end, mut buf) = (HashSet::new(), base, Instant::now() + Duration::from_secs(12), [0u8; 4096]);
    while Instant::now() < end {
        while let Ok(at) = names.try_recv() { if asked.insert(at) { n = n.wrapping_add(1); let _ = s.send_to(&hello(n), at); out.insert(n, (at, true, Instant::now(), 0)); } }
        if let Ok((len, from)) = s.recv_from(&mut buf) {
            let word = |i: usize| buf.get(i..i + 4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()));
            if len < 8 { continue; }
            let Some((at, first, ..)) = out.get(&word(4)).copied().filter(|o| o.0 == from) else { continue };
            out.remove(&word(4));
            if first && len >= 16 && word(0) == 0 {
                n = n.wrapping_add(1);
                let mut o = buf[8..16].to_vec();
                o.extend(1u32.to_be_bytes()); o.extend(n.to_be_bytes()); o.extend(a.hash); o.extend(a.me);
                o.extend(a.got.to_be_bytes()); o.extend(a.left.to_be_bytes()); o.extend(0u64.to_be_bytes());
                o.extend(2u32.to_be_bytes()); o.extend(0u32.to_be_bytes()); o.extend(random::<4>()); o.extend(200u32.to_be_bytes()); o.extend(PORT.to_be_bytes());
                let _ = s.send_to(&o, at);
                out.insert(n, (at, false, Instant::now(), 3));
            } else if !first && len >= 20 && word(0) == 1 { tell(compact(&buf[20..len], false)); }
        }
        // A lost question is asked again; the second kind starts over with the hello.
        let lost: Vec<u32> = out.iter().filter(|(_, o)| o.2.elapsed() > Duration::from_millis(1500 << o.3.min(2))).map(|(k, _)| *k).collect();
        for k in lost { let (at, _, _, tries) = out.remove(&k).unwrap(); if tries < 3 { n = n.wrapping_add(1); let _ = s.send_to(&hello(n), at); out.insert(n, (at, true, Instant::now(), tries + 1)); } }
    }
    Some(())
}

const DOORS: [&str; 5] = ["router.bittorrent.com:6881", "dht.transmissionbt.com:6881", "router.utorrent.com:6881", "dht.libtorrent.org:25401", "dht.aelitis.com:6881"];

/// BEP 5, only asking: from the nodes known nearest to the torrent to those nearer still.
fn dht(a: &Ask, tell: &Tell) -> Option<()> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.set_read_timeout(Some(Duration::from_millis(60))).ok()?;
    let id: [u8; 20] = random();
    let mut q = b"d1:ad2:id20:".to_vec();
    q.extend(id); q.extend(b"9:info_hash20:"); q.extend(a.hash); q.extend(b"e1:q9:get_peers2:roi1e1:t2:jt1:y1:qe");
    let (tx, names) = std::sync::mpsc::channel();
    for d in DOORS { let tx = tx.clone(); let _ = std::thread::Builder::new().stack_size(256 << 10).spawn(move || for at in d.to_socket_addrs().into_iter().flatten() { if let SocketAddr::V4(v) = at { let _ = tx.send(v); } }); }
    drop(tx);
    let far = |n: &[u8]| -> [u8; 20] { std::array::from_fn(|i| n[i] ^ a.hash[i]) };
    let mut next: Vec<([u8; 20], SocketAddrV4)> = a.nodes.lock().unwrap().iter().map(|n| ([0x80; 20], *n)).collect();
    let (mut asked, mut answered, mut told) = (HashSet::new(), Vec::new(), HashSet::new());
    let (end, mut buf, mut quiet) = (Instant::now() + Duration::from_secs(9), [0u8; 2048], Instant::now());
    while Instant::now() < end && quiet.elapsed() < Duration::from_secs(4) {
        while let Ok(at) = names.try_recv() { next.push(([0xff; 20], at)); }
        next.sort_unstable_by_key(|x| x.0);
        for (_, at) in next.drain(..next.len().min(16)).collect::<Vec<_>>() { if asked.len() < 600 && asked.insert(at) { let _ = s.send_to(&q, at); } }
        let mut read_some = 0;
        while let Ok((len, from)) = s.recv_from(&mut buf) {
            read_some += 1;
            let SocketAddr::V4(from) = from else { continue };
            let Some((d, _)) = read(&buf[..len]) else { continue };
            let Some(r) = d.get("r").filter(|_| asked.contains(&from)) else { continue };
            quiet = Instant::now();
            answered.push(from);
            let new: Vec<SocketAddr> = r.get("values").map(Ben::list).unwrap_or_default().iter().filter_map(Ben::text).flat_map(|v| compact(v, v.len() == 18)).filter(|p| told.insert(*p)).collect();
            if !new.is_empty() { tell(new); }
            for n in r.get("nodes").and_then(Ben::text).unwrap_or_default().chunks_exact(26) {
                let at = SocketAddrV4::new(Ipv4Addr::new(n[20], n[21], n[22], n[23]), u16::from_be_bytes([n[24], n[25]]));
                if at.port() > 0 && !asked.contains(&at) { next.push((far(&n[..20]), at)); }
            }
            if read_some >= 24 { break; }
        }
        next.truncate(400);
        if told.len() > 400 { break; }
    }
    if !answered.is_empty() { answered.truncate(150); *a.nodes.lock().unwrap() = answered; }
    Some(())
}

/// Nothing secret depends on these.
pub fn random<const N: usize>() -> [u8; N] {
    use std::hash::{BuildHasher, Hasher};
    let mut out = [0; N];
    for c in out.chunks_mut(8) { let r = std::collections::hash_map::RandomState::new().build_hasher().finish().to_le_bytes(); c.copy_from_slice(&r[..c.len()]); }
    out
}

