//! People who share a made-up film, on this machine: each with a speed and a delay of their own, as on the internet. They
//! answer in the order they were asked, and leave out what was taken back.
#![allow(dead_code)]
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum Way { Fair, /// Stops sending after this many blocks, and says nothing.
    Stops(u32), /// Sends rubbish.
    Lies }

#[derive(Clone, Copy)]
pub struct Person { /// Bytes a second, for everyone who asks together.
    pub speed: f64, pub delay_ms: u64, pub way: Way }

pub struct Film { pub info: Vec<u8>, pub hash: [u8; 20], pub len: u64, pub piece: u32, pub name: String }

/// What the film has at a place: not the same anywhere.
pub fn film(at: u64, out: &mut [u8]) {
    let mut n = at / 8;
    let mut skip = (at % 8) as usize;
    let mut i = 0;
    while i < out.len() {
        let mut x = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x1234_5678_9ABC_DEF1;
        x ^= x >> 29; x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9); x ^= x >> 32;
        let b = x.to_le_bytes();
        let k = (8 - skip).min(out.len() - i);
        out[i..i + k].copy_from_slice(&b[skip..skip + k]);
        i += k; skip = 0; n += 1;
    }
}

impl Film {
    pub fn new(name: &str, len: u64, piece: u32) -> Film {
        use sha1::{Digest, Sha1};
        let count = len.div_ceil(piece.into());
        let threads = 4u64;
        let sums: Vec<Vec<u8>> = std::thread::scope(|s| (0..threads).map(|t| s.spawn(move || {
            let mut out = Vec::new();
            let mut b = vec![0; piece as usize];
            for p in (count * t / threads)..(count * (t + 1) / threads) { let n = (len - p * u64::from(piece)).min(piece.into()) as usize; film(p * u64::from(piece), &mut b[..n]); out.extend_from_slice(&Sha1::digest(&b[..n])); }
            out
        })).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect());
        let sums = sums.concat();
        let mut info = format!("d6:lengthi{len}e4:name{}:{name}12:piece lengthi{piece}e6:pieces{}:", name.len(), sums.len()).into_bytes();
        info.extend_from_slice(&sums);
        info.push(b'e');
        Film { hash: Sha1::digest(&info).into(), info, len, piece, name: name.into() }
    }
    pub fn hex(&self) -> String { self.hash.iter().map(|b| format!("{b:02x}")).collect() }
}

pub struct Swarm { pub film: Arc<Film>, pub people: Vec<SocketAddr>, pub tracker: SocketAddr, pub sent: Arc<AtomicU64> }

impl Swarm {
    pub fn new(film: Film, people: &[Person]) -> Swarm {
        let film = Arc::new(film);
        let sent = Arc::new(AtomicU64::new(0));
        let people: Vec<SocketAddr> = people.iter().map(|who| {
            let door = TcpListener::bind("127.0.0.1:0").unwrap();
            let at = door.local_addr().unwrap();
            let (film, who, sent, line) = (film.clone(), *who, sent.clone(), Arc::new(Mutex::new(Instant::now())));
            std::thread::spawn(move || for c in door.incoming().flatten() { let (f, s, l) = (film.clone(), sent.clone(), line.clone()); std::thread::spawn(move || { let _ = talk(c, f, who, s, l); }); });
            at
        }).collect();
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let tracker = door.local_addr().unwrap();
        let mut body = format!("d8:intervali60e5:peers{}:", people.len() * 6).into_bytes();
        for p in &people { body.extend_from_slice(&[127, 0, 0, 1]); body.extend_from_slice(&p.port().to_be_bytes()); }
        body.push(b'e');
        std::thread::spawn(move || for mut c in door.incoming().flatten() { let mut b = [0; 4096]; let _ = c.read(&mut b); let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()); let _ = c.write_all(&body); });
        Swarm { film, people, tracker, sent }
    }
    pub fn magnet(&self) -> String { format!("magnet:?xt=urn:btih:{}&tr=http%3A%2F%2F127.0.0.1%3A{}%2Fannounce", self.film.hex(), self.tracker.port()) }
}

type Waiting = Arc<(Mutex<(VecDeque<(u32, u32, u32, Instant)>, bool)>, Condvar)>;

fn talk(mut c: TcpStream, film: Arc<Film>, who: Person, sent: Arc<AtomicU64>, line: Arc<Mutex<Instant>>) -> std::io::Result<()> {
    let delay = Duration::from_millis(who.delay_ms);
    c.set_nodelay(true)?;
    let mut hello = [0u8; 68];
    c.read_exact(&mut hello)?;
    // The way there and back once for the connection, and once for this.
    std::thread::sleep(delay * 2);
    let mut o = b"\x13BitTorrent protocol\0\0\0\0\0\x10\0\0".to_vec();
    o.extend_from_slice(&film.hash);
    o.extend_from_slice(b"-qB4600-");
    o.extend_from_slice(format!("{:012}", c.local_addr()?.port()).as_bytes());
    let ext = format!("\x14\0d1:md11:ut_metadatai3ee13:metadata_sizei{}e4:reqqi500ee", film.info.len());
    o.extend_from_slice(&(ext.len() as u32).to_be_bytes());
    o.extend_from_slice(ext.as_bytes());
    let pieces = film.len.div_ceil(film.piece.into()) as usize;
    let mut bits = vec![0xffu8; pieces.div_ceil(8)];
    if pieces % 8 != 0 { *bits.last_mut().unwrap() = 0xff << (8 - pieces % 8); }
    o.extend_from_slice(&(bits.len() as u32 + 1).to_be_bytes());
    o.push(5);
    o.extend_from_slice(&bits);
    c.write_all(&o)?;
    let queue: Waiting = Arc::new((Mutex::new((VecDeque::new(), false)), Condvar::new()));
    let out = Arc::new(Mutex::new(c.try_clone()?));
    {
        let (queue, out, film) = (queue.clone(), out.clone(), film.clone());
        std::thread::spawn(move || {
            let mut n = 0;
            loop {
                let (piece, begin, len, at) = {
                    let mut q = queue.1.wait_while(queue.0.lock().unwrap(), |q| q.0.is_empty() && !q.1).unwrap();
                    if q.1 { return; }
                    // It isn't there yet: it may still be taken back.
                    let wait = q.0[0].3.saturating_duration_since(Instant::now());
                    if !wait.is_zero() { drop(q); std::thread::sleep(wait.min(Duration::from_millis(5))); continue; }
                    q.0.pop_front().unwrap()
                };
                let _ = at;
                if let Way::Stops(after) = who.way { if n >= after { continue; } }
                n += 1;
                let mut b = vec![0; len as usize + 13];
                b[..4].copy_from_slice(&(len + 9).to_be_bytes());
                b[4] = 7;
                b[5..9].copy_from_slice(&piece.to_be_bytes());
                b[9..13].copy_from_slice(&begin.to_be_bytes());
                self::film(u64::from(piece) * u64::from(film.piece) + u64::from(begin), &mut b[13..]);
                if who.way == Way::Lies { b[13] ^= 1; }
                // One line for all of this person's connections.
                let until = { let mut l = line.lock().unwrap(); *l = (*l).max(Instant::now()) + Duration::from_secs_f64(f64::from(len) / who.speed); *l };
                std::thread::sleep(until.saturating_duration_since(Instant::now()));
                sent.fetch_add(len.into(), Ordering::Relaxed);
                if out.lock().unwrap().write_all(&b).is_err() { return; }
            }
        });
    }
    let done = Done(queue.clone());
    let say = |b: &[u8]| -> std::io::Result<()> { let mut m = (b.len() as u32).to_be_bytes().to_vec(); m.extend_from_slice(b); out.lock().unwrap().write_all(&m) };
    let mut theirs = 0;
    loop {
        let mut len = [0; 4];
        c.read_exact(&mut len)?;
        let mut b = vec![0; u32::from_be_bytes(len) as usize];
        c.read_exact(&mut b)?;
        let word = |i: usize| u32::from_be_bytes(b[1 + i * 4..5 + i * 4].try_into().unwrap());
        match b.first() {
            Some(2) => { std::thread::sleep(delay * 2); say(&[1])?; }
            Some(6) => { queue.0.lock().unwrap().0.push_back((word(0), word(1), word(2), Instant::now() + delay * 2)); queue.1.notify_all(); }
            Some(8) => { let w = (word(0), word(1), word(2)); queue.0.lock().unwrap().0.retain(|q| (q.0, q.1, q.2) != w); }
            Some(20) if b[1] == 0 => { let t = String::from_utf8_lossy(&b); if let Some(i) = t.find("ut_metadatai") { theirs = t[i + 12..].split('e').next().unwrap().parse().unwrap_or(0); } }
            Some(20) => {
                let t = String::from_utf8_lossy(&b).into_owned();
                let part: usize = t.split("piecei").nth(1).and_then(|p| p.split('e').next()).and_then(|p| p.parse().ok()).unwrap_or(0);
                let from = part * 16384;
                let mut m = vec![20, theirs];
                m.extend_from_slice(format!("d8:msg_typei1e5:piecei{part}e10:total_sizei{}ee", film.info.len()).as_bytes());
                m.extend_from_slice(&film.info[from..(from + 16384).min(film.info.len())]);
                std::thread::sleep(delay * 2);
                say(&m)?;
            }
            _ => {}
        }
        let _ = &done;
    }
}

struct Done(Waiting);
impl Drop for Done { fn drop(&mut self) { self.0 .0.lock().unwrap().1 = true; self.0 .1.notify_all(); } }
