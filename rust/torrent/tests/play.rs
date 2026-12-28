//! The engine against people on this machine who are quick, slow, gone or lying.
mod swarm;
use jasktv_torrent::{Engine, Options};
use std::io::Read;
use std::time::Instant;
use swarm::{film, Film, Person, Swarm, Way};

fn engine(name: &str, keep: u64) -> (Engine, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("jasktv-torrent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    (Engine::new(Options { dir: dir.clone(), keep, memory: 64 << 20, dht: false }), dir)
}
fn fair(speed: f64, delay_ms: u64) -> Person { Person { speed, delay_ms, way: Way::Fair } }
fn right(r: &mut impl Read, at: u64, len: usize) { let (mut a, mut b) = (vec![0; len], vec![0; len]); r.read_exact(&mut a).unwrap(); film(at, &mut b); assert!(a == b, "the right part at {at}"); }

#[test]
fn a_film_plays_from_anywhere_and_goes_on_another_time() {
    let s = Swarm::new(Film::new("A Film.mkv", 40_000_123, 1 << 20), &[fair(20e6, 5), fair(9e6, 20), fair(1e6, 40)]);
    let (e, dir) = engine("plays", 1 << 40);
    assert!(!e.running(), "nothing runs until something is asked for");
    let t = e.open_magnet(&s.magnet()).unwrap();
    let files = t.files().unwrap();
    assert_eq!((files.len(), files[0].path.as_str(), files[0].len), (1, "A Film.mkv", 40_000_123));
    let mut r = t.read(0, 0).unwrap();
    right(&mut r, 0, 300_000);
    // A jump, and back with another player at the same time.
    let mut far = t.read(0, 30_000_000).unwrap();
    right(&mut far, 30_000_000, 500_000);
    right(&mut r, 300_000, 200_000);
    // The end, and nothing after it.
    let mut end = t.read(0, 39_999_000).unwrap();
    let mut b = Vec::new();
    assert_eq!(end.read_to_end(&mut b).unwrap(), 1123);
    drop((far, end));
    right(&mut r, 500_000, 39_500_123);
    assert!(t.read(4, 0).is_err());
    drop((r, t));
    e.stop();
    std::thread::sleep(std::time::Duration::from_millis(400));

    // Nobody shares it now: what's here plays, from the link alone.
    let (e, _) = (Engine::new(Options { dir: dir.clone(), keep: 1 << 40, memory: 64 << 20, dht: false }), ());
    let t = e.open_magnet(&format!("magnet:?xt=urn:btih:{}", s.film.hex())).unwrap();
    right(&mut t.read(0, 7_000_000).unwrap(), 7_000_000, 3_000_000);
    // Something else changed the file: that part is fetched again, not shown.
    let at = dir.join(s.film.hex()).join("data").join("A Film.mkv");
    let mut whole = std::fs::read(&at).unwrap();
    whole[20_000_000] ^= 1;
    std::fs::write(&at, &whole).unwrap();
    let t = e.open_magnet(&s.magnet()).unwrap();
    right(&mut t.read(0, 19_900_000).unwrap(), 19_900_000, 200_000);
    drop(t);
    e.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn those_who_stop_or_lie_dont_hold_it_up() {
    let bad = |way| Person { speed: 15e6, delay_ms: 5, way };
    let s = Swarm::new(Film::new("Film.mkv", 24 << 20, 1 << 19), &[bad(Way::Stops(20)), bad(Way::Lies), bad(Way::Stops(0)), fair(4e6, 20), fair(4e6, 30)]);
    let (e, dir) = engine("bad", 1 << 40);
    let t = e.open_magnet(&s.magnet()).unwrap();
    let start = Instant::now();
    right(&mut t.read(0, 0).unwrap(), 0, 24 << 20);
    assert!(start.elapsed().as_secs() < 25, "{:?}", start.elapsed());
    drop(t);
    e.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_oldest_goes_when_theres_too_much() {
    let people = [fair(30e6, 2)];
    let (a, b) = (Swarm::new(Film::new("One.mkv", 6 << 20, 1 << 18), &people), Swarm::new(Film::new("Two.mkv", 6 << 20, 1 << 18), &people));
    let (e, dir) = engine("room", 8 << 20);
    for s in [&a, &b] {
        let t = e.open_magnet(&s.magnet()).unwrap();
        right(&mut t.read(0, 0).unwrap(), 0, 6 << 20);
        std::thread::sleep(std::time::Duration::from_millis(600));
        if s.film.name == "Two.mkv" { let keep = t.read(0, 0).unwrap(); e.make_room(0); drop(keep); }
    }
    assert!(!dir.join(a.film.hex()).exists() && dir.join(b.film.hex()).join("data/Two.mkv").is_file());
    e.stop();
    let _ = std::fs::remove_dir_all(dir);
}
