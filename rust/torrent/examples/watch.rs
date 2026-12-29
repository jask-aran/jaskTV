//! watch <magnet> [folder]: opens a torrent among real people, and says how long its start and some jumps take and how fast it goes.
use std::io::Read;
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let link = args.next().expect("a magnet");
    let dir = args.next().map_or_else(|| std::env::temp_dir().join("jasktv-watch"), Into::into);
    let e = jasktv_torrent::Engine::new(jasktv_torrent::Options { dir, keep: 20 << 30, memory: 64 << 20, dht: true });
    let begun = Instant::now();
    let t = e.open_magnet(&link).unwrap();
    let files = match t.files() { Ok(f) => f, Err(e) => { println!("{e}: {:?}", t.stats()); std::process::exit(1) } };
    println!("known after {:.2} s: {:?}", begun.elapsed().as_secs_f64(), t.stats());
    let f = files.iter().max_by_key(|f| f.len).unwrap();
    println!("{} of {} files: {} ({} MB)", f.index, files.len(), f.path, f.len / 1_000_000);
    let mut b = vec![0; 1_500_000.min(f.len as usize / 4)];
    for part in [0.0, 0.5, 0.2, 0.85, 0.35, 0.65, 0.1] {
        let at = (f.len as f64 * part) as u64;
        let from = Instant::now();
        match t.read(f.index, at).and_then(|mut r| r.read_exact(&mut b).map_err(|e| e.to_string())) {
            Ok(()) => println!("at {:>3.0} %: {:.2} s, {:?}", part * 100.0, from.elapsed().as_secs_f64(), t.stats()),
            Err(e) => println!("at {:>3.0} %: {e}, {:?}", part * 100.0, t.stats()),
        }
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    // Straight on for a while: what a film of any size could count on.
    let (mut r, from, mut got) = (t.read(f.index, f.len / 4).unwrap(), Instant::now(), 0u64);
    let mut slowest = f64::MAX;
    for _ in 0..5 {
        let (part, had) = (Instant::now(), got);
        while part.elapsed().as_secs() < 5 { match r.read(&mut b) { Ok(n) if n > 0 => got += n as u64, _ => break } }
        slowest = slowest.min((got - had) as f64 * 8.0 / 1e6 / part.elapsed().as_secs_f64());
    }
    println!("straight on: {:.0} Mbit/s, {slowest:.0} in the slowest 5 s, {:?}", got as f64 * 8.0 / 1e6 / from.elapsed().as_secs_f64(), t.stats());
    e.stop();
}
