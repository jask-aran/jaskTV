//! watch <magnet> [folder]: opens a torrent among real people, and says how long its start and some jumps take.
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
    e.stop();
}
