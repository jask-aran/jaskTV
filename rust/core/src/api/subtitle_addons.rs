//! Subtitles from Stremio add-ons: the ones the user has added that declare the "subtitles" resource, asked for a
//! film or an episode only when the player opens its Subtitles menu. No lookup happens at Home, Sources or startup.
//!
//! An add-on's answer is a list of links to files, not the files: ask first, then fetch the one chosen. The links may
//! hold the user's own keys, so they never go to a client: an offer goes by a random token that lives two minutes, in
//! memory only. Fetching is a plain HTTP(S) download, no cookies, no credentials, no redirect off HTTP(S), at most
//! 4 MiB, and the text is read by the same reader as OpenSubtitles' files (subtitles/read.rs).

use super::*;
use super::addons::{Addons, Manifest, ManifestResource};
use std::io::Read;

// Included here rather than reached through api::subtitles, whose `mod read` is private to that module.
#[path = "subtitles/read.rs"]
pub(super) mod read;

/// How long an offer's token and the add-ons' answer for a film or episode are kept.
const OFFER_TTL: Duration = Duration::from_secs(120);
/// How long one subtitle file may take to arrive.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// How large one subtitle file may be, and the most offers one answer may hold.
const LARGEST: u64 = 4 << 20;
const MOST_OFFERS: usize = 200;
/// How many films' or episodes' offers are remembered at once.
const MOST_QUERIES: usize = 32;

/// One subtitle an add-on offers. `url` stays in core: it can hold the add-on's configuration or keys.
#[derive(Clone, PartialEq)]
pub(super) struct Offer {
    /// Opaque core token, not the add-on's own id.
    pub id: String,
    pub addon: String,
    url: String,
    pub language: String,
    pub name: String,
}

struct Held {
    key: String,
    at: Instant,
    offers: Vec<Offer>,
    silent: Vec<String>,
}

pub(super) struct SubtitleAddons {
    http: ureq::Agent,
    ttl: Duration,
    held: Mutex<Vec<Held>>,
}

impl SubtitleAddons {
    pub(super) fn at(_dir: &Path) -> SubtitleAddons {
        SubtitleAddons::default()
    }

    fn with(timeout: Duration, ttl: Duration) -> SubtitleAddons {
        let http = ureq::AgentBuilder::new().redirects(0).timeout_connect(timeout.min(Duration::from_secs(5))).timeout(timeout).user_agent("jaskTV").build();
        SubtitleAddons { http, ttl, held: Mutex::new(Vec::new()) }
    }

    /// The subtitle offers for one film or episode, and the add-ons that didn't answer. Asking is the only time an
    /// add-on is contacted for subtitles, and only add-ons whose manifest declares the resource are asked.
    pub(super) fn offers(&self, core: &Core, addons: &Addons, show: bool, video: &str, hash: Option<&str>, size: Option<u64>) -> (Vec<Offer>, Vec<String>) {
        let all = addons.manifests(core).into_iter().map(|(a, m)| (a.name.clone(), a, m)).collect();
        self.offer_list(all, |a, res, kind, id, extra| addons.resource_json(core, a, res, kind, id, extra), show, video, hash, size)
    }

    fn offer_list<T: Sync>(
        &self,
        all: Vec<(String, T, Manifest)>,
        ask: impl Fn(&T, &str, &str, &str, &[(&str, &str)]) -> Result<Value, String> + Sync,
        show: bool,
        video: &str,
        hash: Option<&str>,
        size: Option<u64>,
    ) -> (Vec<Offer>, Vec<String>) {
        let video = video.trim();
        if video.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let kind = if show { "series" } else { "movie" };
        let size_text = size.map(|n| n.to_string());
        let key = format!("{kind}\0{video}\0{}\0{}", hash.unwrap_or(""), size_text.as_deref().unwrap_or(""));
        {
            // Expired answers are let go on the next request, never by a timer.
            let mut held = self.held.lock().unwrap();
            held.retain(|h| h.at.elapsed() < self.ttl);
            if let Some(h) = held.iter().find(|h| h.key == key) {
                return (h.offers.clone(), h.silent.clone());
            }
        }
        let mut extra: Vec<(&str, &str)> = Vec::new();
        if let Some(h) = hash.map(str::trim).filter(|h| !h.is_empty()) {
            extra.push(("videoHash", h));
        }
        if let Some(s) = size_text.as_deref() {
            extra.push(("videoSize", s));
        }
        let asking: Vec<(String, &T)> = all.iter().filter(|(_, _, m)| declares(m, "subtitles", kind, video)).map(|(name, item, _)| (name.clone(), item)).collect();
        // One slow add-on shouldn't hold up the others.
        let ask = &ask;
        let answers: Vec<Result<Value, String>> = std::thread::scope(|scope| {
            let jobs: Vec<_> = asking.iter().map(|(_, item)| {
                let (kind, video, extra) = (kind, video, &extra);
                scope.spawn(move || ask(*item, "subtitles", kind, video, extra))
            }).collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("it couldn’t be read".into()))).collect()
        });
        let mut offers: Vec<Offer> = Vec::new();
        let mut silent: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for ((name, _), answer) in asking.iter().zip(answers) {
            match answer {
                // An add-on with nothing for it, as some say with a 404.
                Ok(Value::Null) => {}
                Ok(v) => {
                    let Some(rows) = v["subtitles"].as_array() else { silent.push(name.clone()); continue };
                    for row in rows {
                        if offers.len() >= MOST_OFFERS {
                            break;
                        }
                        let Some(url) = row["url"].as_str().and_then(web_address) else { continue };
                        let language = words(&row["lang"], 32).to_ascii_lowercase();
                        if language.is_empty() || !seen.insert(url.clone()) {
                            continue;
                        }
                        let label = words(&row["label"], 160);
                        let shown = if label.is_empty() { language.clone() } else { label };
                        offers.push(Offer { id: jasktv_engine::crypto::random_secret(18), addon: name.clone(), url, language, name: shown });
                    }
                }
                Err(_) => silent.push(name.clone()),
            }
        }
        {
            let mut held = self.held.lock().unwrap();
            held.retain(|h| h.at.elapsed() < self.ttl);
            if held.len() >= MOST_QUERIES {
                held.remove(0);
            }
            held.push(Held { key, at: Instant::now(), offers: offers.clone(), silent: silent.clone() });
        }
        (offers, silent)
    }

    /// Fetches one offered subtitle, checks it is readable text, and returns its cues. The token must still be live.
    pub(super) fn fetch(&self, _core: &Core, offer_id: &str) -> Result<Vec<read::Cue>, String> {
        self.fetch_offer(offer_id)
    }

    fn fetch_offer(&self, offer_id: &str) -> Result<Vec<read::Cue>, String> {
        let offer = {
            let mut held = self.held.lock().unwrap();
            held.retain(|h| h.at.elapsed() < self.ttl);
            held.iter().flat_map(|h| &h.offers).find(|o| o.id == offer_id).cloned()
        };
        let Some(offer) = offer else { return Err("That subtitle offer has expired. Look again.".into()) };
        let bytes = self.download(&offer.url)?;
        let text = read::decode(&bytes, &offer.language).ok_or_else(|| "The letters in that subtitle can’t be read.".to_string())?;
        let cues = read::cues(&text);
        if cues.is_empty() { Err("There’s nothing to show in that subtitle.".into()) } else { Ok(cues) }
    }

    /// The file behind a link from an add-on: plain HTTP(S) only, every redirect checked again, no cookies or keys.
    fn download(&self, url: &str) -> Result<Vec<u8>, String> {
        let bad = || "That subtitle address can’t be used.".to_string();
        let away = || "Couldn’t fetch that subtitle. Try again.".to_string();
        let too_big = || "That subtitle file is too large.".to_string();
        let mut at = web_address(url).ok_or_else(bad)?;
        for _ in 0..5 {
            let reply = match self.http.get(&at).set("Accept-Encoding", "identity").call() {
                Ok(r) => r,
                Err(ureq::Error::Status(_, _)) => return Err(away()),
                Err(_) => return Err(away()),
            };
            let status = reply.status();
            if (300..400).contains(&status) {
                let to = reply.header("Location").ok_or_else(bad)?;
                let to = addons::redirect(&at, to.trim()).ok_or_else(bad)?;
                at = web_address(&to).ok_or_else(bad)?;
                continue;
            }
            if status != 200 {
                return Err(away());
            }
            if reply.header("Content-Length").and_then(|n| n.trim().parse::<u64>().ok()).is_some_and(|n| n > LARGEST) {
                return Err(too_big());
            }
            let mut bytes = Vec::new();
            reply.into_reader().take(LARGEST + 1).read_to_end(&mut bytes).map_err(|_| away())?;
            if bytes.len() as u64 > LARGEST {
                return Err(too_big());
            }
            return Ok(bytes);
        }
        Err(bad())
    }
}

impl Default for SubtitleAddons {
    fn default() -> Self {
        SubtitleAddons::with(FETCH_TIMEOUT, OFFER_TTL)
    }
}

/// Whether a manifest declares a resource for this kind and id, respecting its types and id prefixes when given.
fn declares(m: &Manifest, what: &str, kind: &str, id: &str) -> bool {
    m.resources.iter().any(|r| match r {
        ManifestResource::Short(name) => name == what && fits(&m.types, &m.prefixes, kind, id),
        ManifestResource::Full { name, types, prefixes } if name == what => {
            let types = if types.is_empty() { &m.types } else { types };
            let prefixes = if prefixes.is_empty() { &m.prefixes } else { prefixes };
            fits(types, prefixes, kind, id)
        }
        _ => false,
    })
}

fn fits(types: &[String], prefixes: &[String], kind: &str, id: &str) -> bool {
    (types.is_empty() || types.iter().any(|t| t == kind)) && (prefixes.is_empty() || prefixes.iter().any(|p| !p.is_empty() && id.starts_with(p)))
}

/// A link we will fetch: HTTP(S), a host, and no embedded login or whitespace.
fn web_address(raw: &str) -> Option<String> {
    let url = raw.trim();
    if url.len() < 8 || url.len() > 4096 || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).or_else(|| {
        if url.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) { Some(&url[7..]) }
        else if url.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) { Some(&url[8..]) }
        else { None }
    })?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    (!authority.is_empty() && !authority.contains('@')).then(|| url.to_string())
}

/// Some words from a JSON value, single spaced and no longer than `most` letters.
fn words(v: &Value, most: usize) -> String {
    let text = v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(most).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn manifest(resources: Vec<ManifestResource>, types: &[&str], prefixes: &[&str]) -> Manifest {
        Manifest {
            name: "Any".into(), resources, catalogs: Vec::new(),
            types: types.iter().map(|s| s.to_string()).collect(), prefixes: prefixes.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn candidate(name: &str, resources: Vec<ManifestResource>, types: &[&str], prefixes: &[&str]) -> (String, String, Manifest) {
        (name.into(), name.into(), manifest(resources, types, prefixes))
    }

    fn answer(rows: Value) -> Value {
        json!({ "subtitles": rows })
    }

    fn one(url: &str, lang: &str, label: &str) -> Value {
        json!({ "id": "x", "url": url, "lang": lang, "label": label })
    }

    fn serve() -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let head = |n: &'static str, v: &str| tiny_http::Header::from_bytes(n, v).unwrap();
                let url = r.url().to_string();
                let response = match url.as_str() {
                    "/good.srt" => tiny_http::Response::from_string("1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\n"),
                    "/moved" => tiny_http::Response::from_string("").with_status_code(302).with_header(head("Location", "/good.srt")),
                    "/away" => tiny_http::Response::from_string("").with_status_code(302).with_header(head("Location", "file:///etc/passwd")),
                    "/big" => tiny_http::Response::new(tiny_http::StatusCode(200), Vec::new(), std::io::Cursor::new(vec![b'x'; (LARGEST + 16) as usize]), None, None),
                    "/junk" => tiny_http::Response::from_string("not subtitles at all"),
                    _ => tiny_http::Response::from_string("").with_status_code(404),
                };
                let _ = r.respond(response);
            }
        });
        base
    }

    fn slow() -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                std::thread::sleep(Duration::from_millis(600));
                let _ = r.respond(tiny_http::Response::from_string("1\r\n00:00:01,000 --> 00:00:02,000\r\nLate\r\n"));
            }
        });
        base
    }

    #[test]
    fn only_addons_that_declare_subtitles_are_asked() {
        let s = SubtitleAddons::default();
        let all = vec![
            candidate("Streams", vec![ManifestResource::Short("stream".into())], &["movie", "series"], &["tt"]),
            candidate("Every", vec![ManifestResource::Short("subtitles".into())], &["movie", "series"], &["tt"]),
            candidate("Shows", vec![ManifestResource::Full { name: "subtitles".into(), types: vec!["series".into()], prefixes: vec!["tt".into()] }], &["movie", "series"], &[]),
            candidate("Films", vec![ManifestResource::Full { name: "subtitles".into(), types: vec!["movie".into()], prefixes: vec![] }], &["movie", "series"], &[]),
            candidate("Kitsu", vec![ManifestResource::Short("subtitles".into())], &["series"], &["kitsu:"]),
        ];
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (offers, silent) = s.offer_list(all, move |who: &String, res: &str, kind: &str, id: &str, extra: &[(&str, &str)]| {
            let extra = extra.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect::<Vec<_>>();
            seen.lock().unwrap().push((who.clone(), res.to_string(), kind.to_string(), id.to_string(), extra));
            Ok(answer(json!([one(&format!("https://{who}.example/a.srt"), "ENG", &format!("{who} label"))])))
        }, true, "tt123:1:2", Some("abc123"), Some(99));
        assert_eq!(silent, Vec::<String>::new());
        let asked = asked.lock().unwrap();
        assert_eq!(asked.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["Every", "Shows"]);
        assert_eq!(offers.iter().map(|o| (o.addon.as_str(), o.language.as_str(), o.name.as_str())).collect::<Vec<_>>(), [("Every", "eng", "Every label"), ("Shows", "eng", "Shows label")]);
        // Every ask names the resource, kind and episode id, with hash and size as extras.
        for (_, res, kind, id, extra) in asked.iter() {
            assert_eq!((res.as_str(), kind.as_str(), id.as_str()), ("subtitles", "series", "tt123:1:2"));
            assert_eq!(extra, &vec![("videoHash".to_string(), "abc123".to_string()), ("videoSize".to_string(), "99".to_string())]);
        }
        drop(asked);
        let film = vec![candidate("Films", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[]), candidate("Unfiltered", vec![ManifestResource::Short("subtitles".into())], &[], &[])];
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let (list, silent) = s.offer_list(film, move |who: &String, _: &str, _: &str, _: &str, extra: &[(&str, &str)]| {
            log.lock().unwrap().push((who.clone(), extra.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect::<Vec<_>>()));
            Ok(Value::Null)
        }, false, "tt7", None, None);
        assert!(list.is_empty() && silent.is_empty(), "a 404 is neither an offer nor a failure");
        assert_eq!(calls.lock().unwrap().iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["Films", "Unfiltered"]);
        assert!(calls.lock().unwrap().iter().all(|c| c.1.is_empty()), "no hash or size means no extras");
    }

    #[test]
    fn without_addons_nothing_is_asked() {
        let s = SubtitleAddons::default();
        let (offers, silent) = s.offer_list(Vec::new(), |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| panic!("asked without add-ons"), true, "tt1:1:1", None, None);
        assert!(offers.is_empty() && silent.is_empty());
        let only_streams = vec![candidate("Streams", vec![ManifestResource::Short("stream".into())], &["movie"], &[])];
        let (offers, silent) = s.offer_list(only_streams, |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| panic!("asked without a subtitles resource"), false, "tt1", None, None);
        assert!(offers.is_empty() && silent.is_empty());
    }

    #[test]
    fn repeated_and_unusable_links_are_left_out() {
        let s = SubtitleAddons::default();
        let all = vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let rows = json!([
            one("https://a.example/one.srt", "en", "English"),
            one("https://a.example/one.srt", "fr", "Same file again"),
            one("ftp://a.example/two.srt", "en", "FTP"),
            one("file:///etc/passwd", "en", "Local file"),
            one("magnet:?xt=urn:btih:aa", "en", "Magnet"),
            one("https://a.example/white space.srt", "en", "Space"),
            one("https://user:pw@a.example/secret.srt", "en", "Login in the link"),
            one("https://a.example/no-lang.srt", "", "No language"),
            { "id": "x", "url": "https://a.example/unlabelled.srt", "lang": "pt-BR" },
            { "id": "x", "url": "https://a.example/caps.srt", "lang": "es", "label": "  Spanish\n" },
        ]);
        let (offers, silent) = s.offer_list(all, move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt1", None, None);
        assert!(silent.is_empty());
        assert_eq!(offers.iter().map(|o| (o.language.as_str(), o.name.as_str(), o.url.as_str())).collect::<Vec<_>>(), [
            ("en", "English", "https://a.example/one.srt"),
            ("pt-br", "pt-br", "https://a.example/unlabelled.srt"),
            ("es", "Spanish", "https://a.example/caps.srt"),
        ]);
        assert!(offers.iter().all(|o| o.id.len() >= 16 && !o.id.contains("a.example")), "the token says nothing of the link");
    }

    #[test]
    fn a_broken_addon_is_silent_but_a_404_is_not() {
        let s = SubtitleAddons::default();
        let all = vec![
            candidate("Broken", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[]),
            candidate("Malformed", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[]),
            candidate("Gone", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[]),
            candidate("Good", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[]),
        ];
        let (offers, silent) = s.offer_list(all, move |who: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| match who.as_str() {
            "Broken" => Err("timeout".into()),
            "Malformed" => Ok(json!({ "subtitles": "not a list" })),
            "Gone" => Ok(Value::Null),
            _ => Ok(answer(json!([one("https://good.example/a.srt", "en", "Good")]))),
        }, false, "tt1", None, None);
        assert_eq!(silent, ["Broken", "Malformed"]);
        assert_eq!(offers.iter().map(|o| o.addon.as_str()).collect::<Vec<_>>(), ["Good"]);
    }

    #[test]
    fn a_fetched_file_becomes_cues_and_broken_links_are_refused() {
        let base = serve();
        let s = SubtitleAddons::with(Duration::from_millis(200), Duration::from_secs(60));
        let urls = format!("{base}/good.srt|{base}/moved|{base}/away|{base}/big|{base}/junk|ftp://a.example/x.srt");
        let rows: Vec<Value> = urls.split('|').enumerate().map(|(i, u)| one(u, "en", &format!("Offer {i}"))).collect();
        let all = vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let (offers, silent) = s.offer_list(all, move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(json!(rows.clone()))), false, "tt9", None, None);
        assert!(silent.is_empty());
        assert_eq!(offers.len(), 5, "the FTP link is never offered");
        let get = |i: usize| s.fetch_offer(&offers[i].id);
        assert_eq!(get(0).unwrap(), (1.0, 2.5, "0,0,Default,,0,0,0,,Hello".to_string()));
        assert_eq!(get(1).unwrap(), get(0).unwrap(), "a redirect within HTTP is followed");
        assert_eq!(get(2).unwrap_err(), "That subtitle address can’t be used.");
        assert_eq!(get(3).unwrap_err(), "That subtitle file is too large.");
        assert_eq!(get(4).unwrap_err(), "There’s nothing to show in that subtitle.");
        assert!(!get(2).unwrap_err().contains(base.as_str()) && !get(3).unwrap_err().contains(base.as_str()), "errors never carry the address");
    }

    #[test]
    fn a_slow_file_times_out_and_an_expired_token_cannot_be_used_again() {
        let slow = slow();
        let s = SubtitleAddons::with(Duration::from_millis(120), Duration::from_millis(80));
        let all = || vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let rows = json!([one(&format!("{slow}/late.srt"), "en", "Late")]);
        let (offers, _) = s.offer_list(all(), move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt5", None, None);
        assert_eq!(s.fetch_offer(&offers[0].id).unwrap_err(), "Couldn’t fetch that subtitle. Try again.");
        let (fresh, _) = s.offer_list(all(), move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(json!([one("https://a.example/a.srt", "en", "A")]))), false, "tt6", None, None);
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(s.fetch_offer(&fresh[0].id).unwrap_err(), "That subtitle offer has expired. Look again.");
        // The old offer's answer is gone too, so asking again goes to the add-on afresh.
        let asked = Arc::new(Mutex::new(0));
        let count = asked.clone();
        let again = |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| { *count.lock().unwrap() += 1; Ok(answer(json!([one("https://a.example/b.srt", "en", "B")]))) };
        let (new, _) = s.offer_list(all(), again, false, "tt6", None, None);
        assert_eq!((asked.lock().unwrap().clone(), new.len()), (1, 1));
    }
}
