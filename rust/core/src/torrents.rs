//! Playing a torrent with no other program: core's side of zedTV's own engine (`rust/torrent`), which runs only while
//! something is watched. Here is where a link leads, whether there's room for it, and the answer a player gets.
use jasktv_torrent::{Options, Torrent};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Left free on the disk, whatever the limit.
const SPARE: u64 = 3_000_000_000;

#[derive(Clone)]
enum Source { Magnet(String), Torrent(Arc<Vec<u8>>) }

pub struct Engine {
    own: jasktv_torrent::Engine,
    dir: PathBuf,
    /// Where links led.
    known: Mutex<HashMap<String, Source>>,
    /// The infohash each link opened as, so figures can be asked for by what is playing, not its key.
    hashes: Mutex<HashMap<String, String>>,
    /// The files there was room made for.
    room: Mutex<HashSet<(String, usize)>>,
}

impl Engine {
    /// `keep`: how much stays on disk, the longest unwatched going first.
    pub fn new(dir: PathBuf, keep: u64) -> Engine {
        let own = jasktv_torrent::Engine::new(Options { dir: dir.clone(), keep, memory: 64 << 20, dht: true });
        Engine { own, dir, known: Default::default(), hashes: Default::default(), room: Default::default() }
    }

    fn open(&self, link: &str) -> Result<Torrent, String> {
        let known = self.known.lock().unwrap().get(link).cloned();
        let source = match known {
            Some(s) => s,
            None => {
                let s = source(link)?;
                let mut all = self.known.lock().unwrap();
                if all.len() >= 64 { all.clear(); }
                all.insert(link.to_string(), s.clone());
                s
            }
        };
        let t = match source { Source::Magnet(m) => self.own.open_magnet(&m), Source::Torrent(t) => self.own.open_torrent(&t) }?;
        let mut all = self.hashes.lock().unwrap();
        if all.len() >= 64 { all.clear(); }
        all.insert(link.to_string(), t.hash());
        Ok(t)
    }

    /// The infohash a link opened as, once it has.
    pub fn hash(&self, link: &str) -> Option<String> { self.hashes.lock().unwrap().get(link).cloned() }

    /// What's in the torrent `link` stands for: a magnet, or the address of a .torrent.
    pub fn files(&self, link: &str) -> Result<Vec<jasktv_torrent::File>, String> { self.open(link)?.files() }

    fn ready(&self, link: &str, index: usize) -> Result<(Torrent, jasktv_torrent::File), String> {
        let t = self.open(link)?;
        let f = t.files()?.into_iter().find(|f| f.index == index).ok_or("it has no such file")?;
        let this = (t.hash(), index);
        if !self.room.lock().unwrap().contains(&this) {
            let new = !self.dir.join(&this.0).join("data").is_dir();
            self.own.make_room(if new { f.len } else { 0 });
            if new && crate::library::free_bytes(&self.dir).is_some_and(|free| free < f.len.saturating_add(SPARE)) { return Err(format!("the disk is too full for it: it's {:.1} GB", f.len as f64 / 1e9)); }
            let mut room = self.room.lock().unwrap();
            // Each is looked at anew now and then: what there was may have gone meanwhile.
            if room.len() >= 8 { room.clear(); }
            room.insert(this);
        }
        Ok((t, f))
    }

    /// Answers `request` with one of a torrent's files, or the part of it that's asked for.
    pub fn respond(&self, request: tiny_http::Request, link: &str, index: usize) {
        let (t, f) = match self.ready(link, index) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("torrents: {e}");
                let _ = request.respond(tiny_http::Response::empty(502));
                return;
            }
        };
        crate::library::serve_from(request, &PathBuf::from(&f.path), f.len, |from| t.read(index, from).inspect_err(|e| eprintln!("torrents: {e}")).ok());
    }
}

/// A link's real infohash: a magnet's own, or the one inside the .torrent its address serves.
pub(crate) fn infohash(link: &str) -> Option<String> {
    match source(link).ok()? {
        Source::Magnet(m) => jasktv_torrent::meta::Magnet::read(&m).map(|m| jasktv_torrent::meta::hex(&m.hash)),
        Source::Torrent(bytes) => jasktv_torrent::meta::Meta::from_torrent(bytes.as_slice()).ok().map(|(m, _)| jasktv_torrent::meta::hex(&m.hash)),
    }
}

/// A magnet as it is; a .torrent's address is fetched, and may lead to a magnet (Prowlarr's do).
fn source(link: &str) -> Result<Source, String> {
    let mut at = link.to_string();
    let web = ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(10)).timeout(Duration::from_secs(40)).build();
    for _ in 0..6 {
        if at.starts_with("magnet:") { return Ok(Source::Magnet(at)); }
        if !at.starts_with("http://") && !at.starts_with("https://") { return Err("it isn't a torrent's address".into()); }
        let answer = web.get(&at).call().map_err(|e| match e { ureq::Error::Status(code, _) => format!("its address answered {code}"), _ => "its address didn't answer".into() })?;
        if (300..400).contains(&answer.status()) {
            let to = answer.header("Location").ok_or("its address leads nowhere")?.to_string();
            at = if to.starts_with('/') { let root = at.splitn(4, '/').take(3).collect::<Vec<_>>().join("/"); format!("{root}{to}") } else { to };
            continue;
        }
        let mut torrent = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(answer.into_reader(), 20_000_000), &mut torrent).map_err(|e| e.to_string())?;
        return Ok(Source::Torrent(Arc::new(torrent)));
    }
    Err("its address leads in circles".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_leads_to_a_magnet_or_a_torrent() {
        let web = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let at = format!("http://{}", web.server_addr().to_ip().unwrap());
        std::thread::spawn(move || for q in web.incoming_requests() {
            let to = match q.url() { "/a" => "/b", "/b" => "magnet:?xt=urn:btih:abc", "/round" => "/round", _ => { let _ = q.respond(tiny_http::Response::from_string("d4:infode")); continue } };
            let _ = q.respond(tiny_http::Response::empty(302).with_header(tiny_http::Header::from_bytes("Location", to).unwrap()));
        });
        assert!(matches!(source(&format!("{at}/a")), Ok(Source::Magnet(m)) if m == "magnet:?xt=urn:btih:abc"));
        assert!(matches!(source(&format!("{at}/x.torrent")), Ok(Source::Torrent(t)) if t.as_slice() == b"d4:infode"));
        assert!(source(&format!("{at}/round")).is_err() && source("ftp://x").is_err());
        let e = Engine::new(std::env::temp_dir().join("jasktv-no-torrents"), 0);
        assert!(e.files("magnet:?dn=nothing").is_err() && !e.own.running(), "nothing runs for what isn't one");
    }
}
