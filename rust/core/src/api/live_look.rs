//! Whether a live stream has anything on it, found without playing it. A provider names streams for games whether or not
//! anything is sent on them, and plays a short clip, a black picture or nothing at all where there's none.
//!
//! An HLS stream starts with a small text that lists its parts: a clip's says where it ends, which a broadcast's never does,
//! and the size of a part says whether its picture moves. So a look costs one or two small requests. It's a connection to
//! the provider all the same: only while nobody of the account watches (gate.rs), and one stream at a time.
use super::*;
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Found {
    /// It's being sent, at this many kilobits a second (0: not known).
    On(u32),
    /// A recording with an end.
    Clip,
    /// Sent, and next to nothing changes in it: black, or a card.
    Still(u32),
    Nothing,
    /// The provider didn't say: refused, or too slow. Nothing is concluded from it.
    Unsure,
}

impl Found {
    /// The word it's remembered by. None: not worth remembering.
    pub(super) fn why(self) -> Option<&'static str> {
        match self {
            Found::On(_) => Some(""),
            Found::Clip => Some("clip"),
            Found::Still(_) => Some("still"),
            Found::Nothing => Some("nothing"),
            Found::Unsure => None,
        }
    }

    pub(super) fn dead(self) -> bool {
        matches!(self, Found::Clip | Found::Still(_) | Found::Nothing)
    }
}

/// Under this many kilobits a second a television picture isn't moving. A low SD channel has twice that.
const STILL: u32 = 250;
/// A list of parts longer than this isn't one.
const LIST: u64 = 512 * 1024;

fn ask(url: &str, agent: &str, until: Option<Instant>) -> Result<ureq::Response, Found> {
    static AGENT: std::sync::LazyLock<ureq::Agent> = std::sync::LazyLock::new(|| {
        ureq::AgentBuilder::new().redirects(5).timeout_connect(Duration::from_secs(4)).timeout_read(Duration::from_secs(4)).build()
    });
    let mut request = AGENT.get(url).set("User-Agent", if agent.is_empty() { "jasktv" } else { agent });
    if let Some(until) = until {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Found::Unsure);
        }
        request = request.timeout(left);
    }
    match request.call() {
        Ok(r) => Ok(r),
        Err(ureq::Error::Status(404 | 410, _)) => Err(Found::Nothing),
        Err(_) => Err(Found::Unsure),
    }
}

/// Where `part` of the list at `list` is.
fn beside(list: &str, part: &str) -> String {
    if part.contains("://") {
        return part.to_string();
    }
    let host = list.find("://").map_or(0, |i| i + 3);
    let root = list[host..].find('/').map_or(list.len(), |i| host + i);
    if part.starts_with('/') {
        return format!("{}{part}", &list[..root]);
    }
    let path = list.split('?').next().unwrap_or(list);
    let folder = path.rfind('/').filter(|i| *i >= root).map_or(path.len(), |i| i);
    format!("{}/{part}", &path[..folder])
}

#[derive(Debug, PartialEq)]
enum Listed {
    /// Another list, for one of its sizes.
    List(String),
    /// Its newest part, and how many seconds that is.
    Part(String, f64),
    End(Found),
}

fn read_list(text: &str) -> Listed {
    if !text.trim_start().starts_with("#EXTM3U") {
        return Listed::End(Found::Unsure);
    }
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if let Some(at) = lines.iter().position(|l| l.starts_with("#EXT-X-STREAM-INF")) {
        let next = lines[at..].iter().find(|l| !l.starts_with('#'));
        return next.map_or(Listed::End(Found::Nothing), |l| Listed::List(l.to_string()));
    }
    if lines.iter().any(|l| l.starts_with("#EXT-X-ENDLIST") || *l == "#EXT-X-PLAYLIST-TYPE:VOD") {
        return Listed::End(Found::Clip);
    }
    let Some(last) = lines.iter().rposition(|l| !l.starts_with('#')) else { return Listed::End(Found::Nothing) };
    let long = lines[..last].iter().rev().find_map(|l| l.strip_prefix("#EXTINF:")?.split(',').next()?.trim().parse().ok());
    Listed::Part(lines[last].to_string(), long.unwrap_or(0.0))
}

/// Looks at the lists only: what's asked for by a player anyway, so it's done even as one is about to open. A provider
/// that starts a stream when it's first asked for has no parts of it yet: one with nothing is asked for once more.
fn glance(url: &str, agent: &str, until: Option<Instant>) -> (Found, Option<(String, f64)>) {
    match glance_once(url, agent, until) {
        (Found::Nothing, _) => {
            std::thread::sleep(Duration::from_millis(700));
            // No time left to ask again says no more than the first answer did.
            if until.is_some_and(|t| t <= Instant::now()) { (Found::Nothing, None) } else { glance_once(url, agent, until) }
        }
        found => found,
    }
}

fn glance_once(url: &str, agent: &str, until: Option<Instant>) -> (Found, Option<(String, f64)>) {
    let mut at = url.to_string();
    for _ in 0..3 {
        let r = match ask(&at, agent, until) {
            Ok(r) => r,
            Err(f) => return (f, None),
        };
        at = r.get_url().to_string();
        let mut text = String::new();
        if std::io::Read::read_to_string(&mut std::io::Read::take(r.into_reader(), LIST), &mut text).is_err() {
            return (Found::Unsure, None);
        }
        match read_list(&text) {
            Listed::List(next) => at = beside(&at, &next),
            Listed::Part(part, long) => return (Found::On(0), Some((beside(&at, &part), long))),
            Listed::End(f) => return (f, None),
        }
    }
    (Found::Unsure, None)
}

fn is_list(url: &str) -> bool {
    url.split('?').next().is_some_and(|p| p.ends_with(".m3u8"))
}

/// What was read of a stream.
struct Got {
    bytes: usize,
    /// That was all of it.
    whole: bool,
    /// It's words, not a picture: a page or a message.
    words: bool,
    /// How it begins.
    head: Vec<u8>,
}

/// Reads up to `most` bytes, for a few seconds, and for as long as `go` says so.
fn some_of(r: ureq::Response, most: usize, go: &dyn Fn() -> bool) -> Got {
    let (mut from, mut buf, end) = (r.into_reader(), [0u8; 16 * 1024], Instant::now() + Duration::from_secs(4));
    let mut got = Got { bytes: 0, whole: false, words: false, head: Vec::new() };
    while got.bytes < most && Instant::now() < end && go() {
        match std::io::Read::read(&mut from, &mut buf) {
            Ok(0) => {
                got.whole = true;
                break;
            }
            Ok(k) => {
                if got.bytes == 0 {
                    got.words = matches!(buf[..k].trim_ascii_start().first(), Some(b'<' | b'{'));
                }
                if got.bytes < 16 * 1024 {
                    got.head.extend_from_slice(&buf[..k]);
                }
                got.bytes += k;
            }
            Err(_) => break,
        }
    }
    got
}

/// The whole look: whether the stream is sent, and whether its picture moves. `go`: whether it may still ask. Someone who
/// presses play meanwhile isn't to find the provider's one stream taken by this. `made`: what it's made of, from the piece
/// that is read of it anyway.
fn look(url: &str, agent: &str, go: &dyn Fn() -> bool, made: &mut String) -> Found {
    let (part, long) = if is_list(url) {
        match glance(url, agent, None) {
            (Found::On(_), Some(p)) => p,
            (f, _) => return f,
        }
    } else {
        (url.to_string(), 0.0)
    };
    if !go() {
        return Found::Unsure;
    }
    let r = match ask(&part, agent, None) {
        Ok(r) => r,
        Err(f) => return f,
    };
    let size = r.header("Content-Length").and_then(|n| n.parse::<f64>().ok()).filter(|n| *n > 0.0);
    // Its size says how much moves in it. Where the server doesn't say, as much is read as a still picture never has.
    let most = if size.is_some() || long <= 0.5 { 32 * 1024 } else { (f64::from(STILL) * 125.0 * long.min(12.0)) as usize + 1 };
    let got = some_of(r, most, go);
    if got.words {
        return Found::Unsure;
    }
    *made = super::live_made::made(&got.head).unwrap_or_default();
    if got.bytes < 8 * 1024 {
        // One that is only slow to come may well have something on it.
        return if got.whole { Found::Nothing } else { Found::Unsure };
    }
    // A broadcast sent as one stream has no size.
    if long == 0.0 && size.is_some() && !is_list(url) {
        return Found::Clip;
    }
    let size = size.or(got.whole.then_some(got.bytes as f64));
    match size.filter(|_| long > 0.5).map(|n| (n * 8.0 / long / 1000.0) as u32) {
        Some(kbps) if kbps < STILL => Found::Still(kbps),
        kbps => Found::On(kbps.unwrap_or(0)),
    }
}

/// Which of a tour's finds to keep. Some providers answer with a clip while they still count another stream, one that has
/// just closed too, whichever stream is asked for: then a clip says nothing of this one. So nothing is called dead unless
/// the login was quiet, or gave another stream's picture in the same few seconds.
#[derive(Default)]
struct Judge {
    asked: HashSet<String>,
    /// Logins that show what they have.
    sure: HashSet<String>,
    doubted: Vec<(String, String, Found)>,
}

impl Judge {
    /// Before the first look at `login`.
    fn meet(&mut self, login: &str, quiet: impl FnOnce() -> bool) {
        if self.asked.insert(login.to_string()) && quiet() {
            self.sure.insert(login.to_string());
        }
    }

    /// What to keep, now that this was found.
    fn found(&mut self, login: &str, key: &str, found: Found) -> Vec<(String, Found)> {
        if found.dead() && !self.sure.contains(login) {
            self.doubted.push((login.to_string(), key.to_string(), found));
            return vec![];
        }
        let mut keep = vec![];
        if matches!(found, Found::On(_)) {
            self.sure.insert(login.to_string());
            let (these, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.doubted).into_iter().partition(|d| d.0 == login);
            self.doubted = rest;
            keep.extend(these.into_iter().map(|d| (d.1, d.2)));
        }
        if found != Found::Unsure {
            keep.push((key.to_string(), found));
        }
        keep
    }
}

/// Streams a look said nothing certain of, and when: they rest for a while. The page asks every few seconds, and each look
/// is a connection the provider may count.
static RESTING: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
const REST: Duration = Duration::from_secs(120);

fn rest(key: &str) {
    RESTING.lock().unwrap().push((key.to_string(), Instant::now()));
}

/// The games' streams are being looked at: what's said of them is about to change.
pub(super) static LOOKING: AtomicBool = AtomicBool::new(false);
/// How long a look counts.
pub(super) const LOOKED: i64 = 12 * jasktv_engine::live::events::MINUTE;
/// The most streams looked at in one go.
const MOST: usize = 24;

/// For each of `games` (a game's streams, the best first): looks until one is found that has something on. In the
/// background, and only while nobody of the account watches.
pub(super) fn tour(core: &Core, games: Vec<Vec<String>>) {
    let resting: HashSet<String> = {
        let mut all = RESTING.lock().unwrap();
        all.retain(|r| r.1.elapsed() < REST);
        all.iter().map(|r| r.0.clone()).collect()
    };
    let awake = games.into_iter().map(|g| g.into_iter().filter(|k| !resting.contains(k)).collect::<Vec<_>>());
    let due: Vec<Vec<String>> = awake.filter(|g| live_pages::unknown(core, g)).collect();
    if due.is_empty() || LOOKING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let Some(core) = core.api.core() else {
        LOOKING.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    };
    std::thread::spawn(move || {
        let (mut left, mut judge) = (MOST, Judge::default());
        'all: for game in due {
            for key in game {
                match live_pages::looked(&core, &key) {
                    Some(true) => break,
                    Some(false) => continue,
                    None => {}
                }
                let full = format!("live|{key}");
                let Some(login) = login_of(&core, &full) else { continue };
                judge.meet(&login, || crate::logins::quiet(&core, &full));
                let Some(lease) = (left > 0).then(|| background(&core, &login, Kind::Look, Duration::ZERO)).flatten() else { break 'all };
                left -= 1;
                let Some(url) = live::direct(&core, &full) else {
                    rest(&key);
                    continue;
                };
                let mut made = String::new();
                let found = look(&url, &agent_of(&core, &key), &|| lease.ok(), &mut made);
                // Someone pressed play meanwhile: whatever was seen may be the provider turning one of the two away.
                if !lease.ok() {
                    break 'all;
                }
                drop(lease);
                let keep = judge.found(&login, &key, found);
                if !keep.iter().any(|k| k.0 == key) {
                    rest(&key);
                }
                for (k, found) in keep {
                    live_pages::found(&core, &k, found, if k == key { made.as_str() } else { "" });
                }
                // On, and not to be played here: one that is may still be found.
                if !found.dead() && live_pages::looked(&core, &key) != Some(false) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        LOOKING.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// The last stream a player was told has nothing on it, when, and why.
static TOLD: Mutex<Option<(String, Instant, &'static str)>> = Mutex::new(None);
/// How long a player waits for a look: an app gives core 5 seconds to say where a stream is, and then asks again.
const GLANCE: Duration = Duration::from_millis(3500);

/// As a stream is about to be played that hasn't lately: why there's nothing on it ([`Found::why`]), so the next can be
/// tried at once. None: it may be played.
pub(super) fn empty(core: &Core, key: &str, url: &str) -> Option<&'static str> {
    if !is_list(url) || live_pages::proven(core, key) {
        return None;
    }
    // The player asks where it is, is told it's nowhere, and asks once more: one look answers both. By this device's own
    // looks only, so that "Retry" a moment later asks the provider anew.
    let told = TOLD.lock().unwrap().as_ref().filter(|t| t.0 == key && t.1.elapsed() < Duration::from_secs(5)).map(|t| t.2);
    if told.is_some() {
        return told;
    }
    let found = glance(url, &agent_of(core, key), Some(Instant::now() + GLANCE)).0;
    let why = found.why().filter(|_| found.dead())?;
    *TOLD.lock().unwrap() = Some((key.to_string(), Instant::now(), why));
    // What this player had open before may still be counted, and a clip be the provider's answer to that ([`Judge`]): it's
    // kept as one that wouldn't open. A look once the login is quiet has the last word.
    live_pages::wouldnt_open(core, key);
    Some(why)
}

fn agent_of(core: &Core, key: &str) -> String {
    let uid = key.split('|').next().unwrap_or("");
    core.link.synced(|s| s.playlists.get(uid).and_then(|p| p["userAgent"].as_str().map(str::to_string))).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_says_what_is_on() {
        let live = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:81\n#EXTINF:6.0,\n/hls/81.ts\n#EXTINF:5.5,\n/hls/82.ts\n";
        assert_eq!(read_list(live), Listed::Part("/hls/82.ts".into(), 5.5));
        assert_eq!(read_list(&format!("{live}#EXT-X-ENDLIST\n")), Listed::End(Found::Clip));
        assert_eq!(read_list("#EXTM3U\n#EXT-X-TARGETDURATION:6\n"), Listed::End(Found::Nothing));
        assert_eq!(read_list("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9\nhd/i.m3u8?t=1\n#EXT-X-STREAM-INF:BANDWIDTH=1\nsd/i.m3u8\n"), Listed::List("hd/i.m3u8?t=1".into()));
        assert_eq!(read_list("<html>Too many connections</html>"), Listed::End(Found::Unsure), "nothing is concluded from it");
    }

    #[test]
    fn a_part_is_beside_its_list() {
        let list = "http://tv.example:80/live/u/p/1.m3u8?token=a/b";
        assert_eq!(beside(list, "2.ts"), "http://tv.example:80/live/u/p/2.ts");
        assert_eq!(beside(list, "/hls/2.ts"), "http://tv.example:80/hls/2.ts");
        assert_eq!(beside(list, "http://other.example/2.ts"), "http://other.example/2.ts");
        assert_eq!(beside("http://tv.example", "2.ts"), "http://tv.example/2.ts");
    }

    /// A small provider: a broadcast, a clip, a black channel, one with no parts, one that isn't there and one refused.
    #[test]
    fn looking_tells_a_broadcast_from_a_clip_and_from_black() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        std::thread::spawn(move || {
            let mut asked = false;
            for r in server.incoming_requests() {
                let live = |n: &str| format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:9\n#EXTINF:4.0,\n{n}\n").into_bytes();
                let (code, body) = match r.url() {
                    "/game.m3u8" => (200, live("game.ts")),
                    "/clip.m3u8" => (200, [live("game.ts"), b"#EXT-X-ENDLIST\n".to_vec()].concat()),
                    "/black.m3u8" => (200, live("black.ts")),
                    "/quiet.m3u8" => (200, b"#EXTM3U\n#EXT-X-TARGETDURATION:4\n".to_vec()),
                    "/game.ts" | "/clip.mp4" => (200, vec![7; 2_000_000]),
                    "/black.ts" => (200, vec![7; 40_000]),
                    "/busy.m3u8" => (403, vec![]),
                    "/words.ts" => (200, b"<html>Too many connections</html>".to_vec()),
                    "/said.m3u8" => (200, live("words.ts")),
                    "/late.m3u8" if !std::mem::replace(&mut asked, true) => (404, vec![]),
                    "/late.m3u8" => (200, live("game.ts")),
                    _ => (404, vec![]),
                };
                // A file says how long it is; a part may not.
                let whole = if matches!(r.url(), "/clip.mp4" | "/words.ts") { usize::MAX } else { 32 * 1024 };
                let _ = r.respond(tiny_http::Response::from_data(body).with_chunked_threshold(whole).with_status_code(code));
            }
        });
        let at = |p: &str| look(&format!("{base}{p}"), "", &|| true, &mut String::new());
        assert!(matches!(at("/game.m3u8"), Found::On(_)));
        assert_eq!(at("/clip.m3u8"), Found::Clip);
        assert_eq!(at("/black.m3u8"), Found::Still(80));
        assert_eq!(at("/quiet.m3u8"), Found::Nothing);
        assert_eq!(at("/gone.m3u8"), Found::Nothing);
        assert_eq!(at("/busy.m3u8"), Found::Unsure);
        assert_eq!(at("/clip.mp4"), Found::Clip);
        assert_eq!((at("/words.ts"), at("/said.m3u8")), (Found::Unsure, Found::Unsure), "a message isn't a clip");
        assert!(matches!(at("/late.m3u8"), Found::On(_)), "it began when it was first asked for");
        assert_eq!(look(&format!("{base}/game.m3u8"), "", &|| false, &mut String::new()), Found::Unsure, "someone pressed play");
        assert_eq!(glance(&format!("{base}/clip.m3u8"), "", Some(Instant::now())).0, Found::Unsure, "out of time");
    }

    /// A part that stops coming half way says nothing of the stream.
    #[test]
    fn a_slow_stream_is_not_an_empty_one() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/slow.ts", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut to = server.accept().unwrap().0;
            let _ = std::io::Read::read(&mut to, &mut [0; 1024]);
            let _ = std::io::Write::write_all(&mut to, b"HTTP/1.1 200 OK\r\n\r\nG1234");
            std::thread::sleep(Duration::from_secs(6));
        });
        assert_eq!(look(&url, "", &|| true, &mut String::new()), Found::Unsure);
    }

    #[test]
    fn nothing_is_dead_while_the_provider_may_count_another() {
        let k = |key: &str, f| (key.to_string(), f);
        let mut j = Judge::default();
        j.meet("a", || false);
        assert!(j.found("a", "1", Found::Clip).is_empty());
        assert!(j.found("a", "2", Found::Unsure).is_empty());
        // It shows another stream all the same, so the clip was the first one's own.
        assert_eq!(j.found("a", "3", Found::On(4000)), [k("1", Found::Clip), k("3", Found::On(4000))]);
        assert_eq!(j.found("a", "4", Found::Nothing), [k("4", Found::Nothing)]);
        j.meet("b", || true);
        assert_eq!(j.found("b", "5", Found::Clip), [k("5", Found::Clip)]);
    }
}
