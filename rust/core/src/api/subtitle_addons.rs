//! Subtitles from Stremio add-ons: the ones the user has added that declare the "subtitles" resource, asked for a
//! film or an episode only when the player opens its Subtitles menu. No lookup happens at Home, Sources or startup.
//!
//! An add-on's answer is a list of links to files, not the files: ask first, then fetch the one chosen. The links may
//! hold the user's own keys, so they never go to a client: an offer goes by a random token that lives two minutes, in
//! memory only. Fetching is a plain HTTP(S) download, no cookies, no credentials, no redirect off HTTP(S), at most
//! 4 MiB, and the text is read by the same reader as OpenSubtitles' files (subtitles/read.rs).

use super::*;
use super::addons::{clean_text, gated, local_authority, Addons, Manifest, ManifestResource};
use std::io::Read;

// Included here rather than reached through api::subtitles, whose `mod read` is private to that module.
#[path = "subtitles/read.rs"]
pub(super) mod read;

/// How long an offer's token and the add-ons' answer for a film or episode are kept.
const OFFER_TTL: Duration = Duration::from_secs(120);
/// How long one subtitle file may take to arrive, redirects included.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// How large one subtitle file may be, and the most offers one answer may hold.
const LARGEST: u64 = 4 << 20;
const MOST_OFFERS: usize = 200;
/// How many films' or episodes' offers are remembered at once.
const MOST_QUERIES: usize = 32;
/// The shared reader rescans a line's text for every '<' before a '>'; more tags than this in one line are refused.
const MOST_TAGS: usize = 32;

/// One subtitle an add-on offers. `url` stays in core: it can hold the add-on's configuration or keys.
#[derive(Clone, PartialEq)]
pub(super) struct Offer {
    /// Opaque core token, not the add-on's own id.
    pub id: String,
    pub addon: String,
    addon_id: String,
    url: String,
    /// The add-on's own local host, the only local destination this offer may reach.
    owner: Option<String>,
    pub language: String,
    pub name: String,
}

struct Held {
    /// The film or episode, its extras and the add-ons asked.
    key: String,
    at: Instant,
    offers: Vec<Offer>,
    silent: Vec<String>,
}

pub(super) struct SubtitleAddons {
    http: ureq::Agent,
    timeout: Duration,
    ttl: Duration,
    state: Mutex<State>,
    /// Told when a lookup in flight has published its answer.
    ready: Condvar,
}

#[derive(Default)]
struct State {
    held: Vec<Held>,
    /// Keys being looked up now: a second ask for one waits and shares the answer, so there is one set of tokens.
    flying: HashSet<String>,
    waiting: usize,
}

/// Marks a lookup as done, answer or not (even on a panic), and wakes those waiting for it.
struct Flight<'a> {
    owner: &'a SubtitleAddons,
    key: String,
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.owner.state.lock().unwrap_or_else(|e| e.into_inner()).flying.remove(&self.key);
        self.owner.ready.notify_all();
    }
}

impl SubtitleAddons {
    pub(super) fn at(_dir: &Path) -> SubtitleAddons {
        SubtitleAddons::default()
    }

    fn with(timeout: Duration, ttl: Duration) -> SubtitleAddons {
        // Only parses addresses; every download hop builds its own agent (see `hop`).
        SubtitleAddons { http: hop(timeout), timeout, ttl, state: Mutex::new(State::default()), ready: Condvar::new() }
    }

    /// The subtitle offers for one film or episode, and the add-ons that didn't answer. Asking is the only time an
    /// add-on is contacted for subtitles, and only add-ons whose manifest declares the resource are asked.
    pub(super) fn offers(&self, core: &Core, addons: &Addons, show: bool, video: &str, hash: Option<&str>, size: Option<u64>) -> (Vec<Offer>, Vec<String>) {
        let all: Vec<_> = addons.manifests(core).into_iter().map(|(a, m)| (a.id.clone(), a.name.clone(), a, m)).collect();
        let owners: HashMap<String, (Option<String>, String)> = all.iter()
            .map(|(id, _, a, _)| (id.clone(), (a.origin(), a.manifest_url().to_string()))).collect();
        let (mut offers, silent) = self.offer_list(all, |a, res, kind, id, extra| addons.resource_json(core, a, res, kind, id, extra), show, video, hash, size);
        let clean = |o: &mut Offer| {
            if let Some((owner, manifest)) = owners.get(&o.addon_id) {
                o.owner = owner.clone();
                o.name = clean_text(&o.name, manifest, &o.language);
            }
        };
        for o in &mut offers { clean(o); }
        {
            let mut st = self.state.lock().unwrap();
            for h in &mut st.held {
                for o in &mut h.offers { clean(o); }
            }
        }
        (offers, silent)
    }

    fn offer_list<T: Sync>(
        &self,
        all: Vec<(String, String, T, Manifest)>,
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
        let media = format!("{kind}\0{video}\0{}\0{}", hash.unwrap_or(""), size_text.as_deref().unwrap_or(""));
        let mut identity = String::new();
        for (id, name, _, m) in &all {
            if declares(m, "subtitles", kind, video) {
                identity.push_str(id);
                identity.push('\0');
                identity.push_str(name);
                identity.push('\0');
            }
        }
        let key = format!("{media}\0{identity}");
        let mut st = self.state.lock().unwrap();
        loop {
            // Expired answers are let go on the next request, never by a timer.
            st.held.retain(|h| h.at.elapsed() < self.ttl);
            if let Some(h) = st.held.iter().find(|h| h.key == key) {
                return (h.offers.clone(), h.silent.clone());
            }
            if !st.flying.contains(&key) {
                break;
            }
            st.waiting += 1;
            st = self.ready.wait(st).unwrap();
            st.waiting -= 1;
        }
        st.flying.insert(key.clone());
        drop(st);
        let _flight = Flight { owner: self, key: key.clone() };
        let mut extra: Vec<(&str, &str)> = Vec::new();
        if let Some(h) = hash.map(str::trim).filter(|h| !h.is_empty()) {
            extra.push(("videoHash", h));
        }
        if let Some(s) = size_text.as_deref() {
            extra.push(("videoSize", s));
        }
        let asking: Vec<(String, String, &T)> = all.iter().filter(|(_, _, _, m)| declares(m, "subtitles", kind, video))
            .map(|(id, name, item, _)| (id.clone(), name.clone(), item)).collect();
        // One slow add-on shouldn't hold up the others, and a page of them shouldn't take a thread each.
        let answers: Vec<Result<Value, String>> = super::addons::each_in_parallel(&asking, |entry: &(String, String, &T)| {
            ask(entry.2, "subtitles", kind, video, &extra)
        });
        let mut offers: Vec<Offer> = Vec::new();
        let mut silent: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for ((id, name, _), answer) in asking.iter().zip(answers) {
            match answer {
                // An add-on with nothing for it, as some say with a 404.
                Ok(Value::Null) => {}
                Ok(v) => {
                    let Some(rows) = v["subtitles"].as_array() else { silent.push(name.clone()); continue };
                    for row in rows {
                        if offers.len() >= MOST_OFFERS {
                            break;
                        }
                        let Some(url) = row["url"].as_str().and_then(|u| web_address(&self.http, u)) else { continue };
                        let Some(language) = clean_language(&row["lang"]) else { continue };
                        if !seen.insert(url.clone()) {
                            continue;
                        }
                        let shown = label_for(&row["label"], &url, &language);
                        offers.push(Offer { id: jasktv_engine::crypto::random_secret(18), addon: name.clone(), addon_id: id.clone(), url, owner: None, language, name: shown });
                    }
                }
                Err(_) => silent.push(name.clone()),
            }
        }
        {
            // Older answers for the same film stay: their tokens live until their own expiry.
            let mut st = self.state.lock().unwrap();
            st.held.retain(|h| h.at.elapsed() < self.ttl);
            if st.held.len() >= MOST_QUERIES {
                st.held.remove(0);
            }
            st.held.push(Held { key, at: Instant::now(), offers: offers.clone(), silent: silent.clone() });
        }
        (offers, silent)
    }

    /// Fetches one offered subtitle, checks it is readable text, and returns its cues. The token must still be live and
    /// its add-on still installed.
    pub(super) fn fetch(&self, core: &Core, offer_id: &str) -> Result<Vec<read::Cue>, String> {
        let installed: Vec<String> = core.api.addons.manifests(core).into_iter().map(|(a, _)| a.id).collect();
        self.fetch_offer(offer_id, &installed)
    }

    fn fetch_offer(&self, offer_id: &str, installed: &[String]) -> Result<Vec<read::Cue>, String> {
        let offer = {
            let mut st = self.state.lock().unwrap();
            st.held.retain(|h| h.at.elapsed() < self.ttl);
            st.held.iter().flat_map(|h| &h.offers).find(|o| o.id == offer_id).cloned()
        };
        let Some(offer) = offer else { return Err("That subtitle offer has expired. Look again.".into()) };
        if !installed.iter().any(|id| id == &offer.addon_id) {
            return Err("That subtitle add-on isn’t installed any more.".into());
        }
        let bytes = self.download(&offer.url, offer.owner.clone())?;
        let text = read::decode(&bytes, &offer.language).ok_or_else(|| "The letters in that subtitle can’t be read.".to_string())?;
        if !tags_are_sane(&text) {
            return Err("That subtitle file has too many tags.".into());
        }
        let cues = read::cues(&text);
        if cues.is_empty() { Err("There’s nothing to show in that subtitle.".into()) } else { Ok(cues) }
    }

    /// The file behind a link from an add-on: plain HTTP(S) only, every redirect resolved and checked again, no
    /// cookies or keys, one deadline for the whole fetch. Only the add-on's own authority may be local.
    fn download(&self, url: &str, owner: Option<String>) -> Result<Vec<u8>, String> {
        let bad = || "That subtitle address can’t be used.".to_string();
        let away = || "Couldn’t fetch that subtitle. Try again.".to_string();
        let too_big = || "That subtitle file is too large.".to_string();
        let mut at = web_address(&self.http, url).ok_or_else(bad)?;
        let until = Instant::now() + self.timeout;
        for _ in 0..5 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(away());
            }
            // A new agent per hop, so connecting is held to what is left of the one deadline too, and the resolver
            // checks the address actually connected to against the destination policy.
            let agent = gated(ureq::AgentBuilder::new().redirects(0).timeout_connect(left).timeout(left).user_agent("jaskTV"), owner.clone());
            let reply = agent.get(&at).set("Accept-Encoding", "identity").call().map_err(|_| away())?;
            let status = reply.status();
            if (300..400).contains(&status) {
                let to = reply.header("Location").ok_or_else(bad)?;
                let current = self.http.get(&at).request_url().map_err(|_| bad())?;
                let next = current.as_url().join(to.trim()).map_err(|_| bad())?;
                at = web_address(&self.http, next.as_str()).ok_or_else(bad)?;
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

    #[cfg(test)]
    fn allow_local(&self, base: &str) {
        let owner = local_authority(base);
        let mut st = self.state.lock().unwrap();
        for h in &mut st.held {
            for o in &mut h.offers { o.owner = owner.clone(); }
        }
    }
}

impl Default for SubtitleAddons {
    fn default() -> Self {
        SubtitleAddons::with(FETCH_TIMEOUT, OFFER_TTL)
    }
}

/// An agent for parsing addresses without following redirects; downloads build a gated agent per hop.
fn hop(left: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new().redirects(0).timeout_connect(left).timeout(left).user_agent("jaskTV").build()
}

/// Whether a manifest declares a resource for this kind and id. Short resources take the manifest's types and
/// prefixes; a full resource's own prefixes replace them, and none means any id.
fn declares(m: &Manifest, what: &str, kind: &str, id: &str) -> bool {
    m.resources.iter().any(|r| match r {
        ManifestResource::Short(name) => name == what && fits(&m.types, &m.prefixes, kind, id),
        ManifestResource::Full { name, types, prefixes } if name == what => {
            let types = if types.is_empty() { &m.types } else { types };
            fits(types, prefixes, kind, id)
        }
        _ => false,
    })
}

fn fits(types: &[String], prefixes: &[String], kind: &str, id: &str) -> bool {
    (types.is_empty() || types.iter().any(|t| t == kind)) && (prefixes.is_empty() || prefixes.iter().any(|p| !p.is_empty() && id.starts_with(p)))
}

/// A link we will fetch: HTTP(S), a host, and no embedded login or whitespace, parsed as the HTTP client will.
fn web_address(http: &ureq::Agent, raw: &str) -> Option<String> {
    let url = raw.trim();
    if url.len() < 8 || url.len() > 4096 || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let authority = url.split_once("://").map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or("")).unwrap_or("");
    if authority.contains('@') {
        return None;
    }
    let request = http.get(url);
    let parsed = request.request_url().ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    if parsed.host().is_empty() {
        return None;
    }
    let inner = parsed.as_url();
    if !inner.username().is_empty() || inner.password().is_some() {
        return None;
    }
    Some(url.to_string())
}

/// Some words from a JSON value, single spaced and no longer than `most` letters.
fn words(v: &Value, most: usize) -> String {
    let text = v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(most).collect()
}

/// A short plain name: letters, digits, spaces, '-' and '_' only, so no address can pass as one.
fn plain(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
}

/// An add-on's language as the client may see it: a known code (three letters become two), or a short plain name.
/// Anything with an address in it, or too long, is None and the offer is left out.
fn clean_language(v: &Value) -> Option<String> {
    let raw = words(v, 33).to_ascii_lowercase();
    if raw.chars().count() > 32 || !plain(&raw) {
        return None;
    }
    let (first, region) = raw.split_once('-').map_or((raw.as_str(), None), |(a, b)| (a, Some(b)));
    let code = read::short_code(first);
    Some(match region { Some(r) => format!("{code}-{r}"), None => code })
}

/// A display label that never carries a link, its host or anything address-like: those can hold the add-on's keys.
/// Otherwise it falls back to the (already clean) language.
fn label_for(v: &Value, url: &str, language: &str) -> String {
    let label = words(v, 80);
    let lower = label.to_ascii_lowercase();
    let host = url.split("://").nth(1).and_then(|rest| rest.split(['/', '?', '#', '@']).next()).unwrap_or("").to_ascii_lowercase();
    let link = lower.contains(['/', ':', '?', '=', '&', '@']) || lower.contains("www.") || (!host.is_empty() && lower.contains(&host));
    if label.is_empty() || link { language.to_string() } else { label }
}

/// The shared reader rescans from each '<' to the next '>', so a line dense with them is refused before it is read.
fn tags_are_sane(text: &str) -> bool {
    text.lines().all(|line| line.bytes().filter(|b| *b == b'<').take(MOST_TAGS + 1).count() <= MOST_TAGS)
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

    fn candidate(name: &str, resources: Vec<ManifestResource>, types: &[&str], prefixes: &[&str]) -> (String, String, String, Manifest) {
        (name.into(), name.into(), name.into(), manifest(resources, types, prefixes))
    }

    fn installed(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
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
                    "/cafe.srt" => tiny_http::Response::from_data(b"1\r\n00:00:01,000 --> 00:00:02,000\r\nCaf\xe9\r\n".to_vec()),
                    "/rus.srt" => tiny_http::Response::from_data(b"1\r\n00:00:01,000 --> 00:00:02,000\r\n\xcf\xf0\xe8\xe2\xe5\xf2\r\n".to_vec()),
                    "/junk" => tiny_http::Response::from_string("not subtitles at all"),
                    "/subs/one.srt" => tiny_http::Response::from_string("").with_status_code(302).with_header(head("Location", "?v=2")),
                    "/subs/one.srt?v=2" => tiny_http::Response::from_string("1\r\n00:00:01,000 --> 00:00:02,500\r\nQuery\r\n"),
                    "/brackets" => tiny_http::Response::from_string(format!("1\r\n00:00:01,000 --> 00:00:02,000\r\n{}>\r\n", "<".repeat(100_000))),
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

    fn chain() -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let head = |n: &'static str, v: &str| tiny_http::Header::from_bytes(n, v).unwrap();
                let url = r.url().to_string();
                let n = url.strip_prefix("/r").and_then(|s| s.parse::<u32>().ok());
                let response = match n {
                    Some(n) if n < 4 => {
                        std::thread::sleep(Duration::from_millis(100));
                        let to = format!("/r{}", n + 1);
                        tiny_http::Response::from_string("").with_status_code(302).with_header(head("Location", to.as_str()))
                    }
                    Some(_) => tiny_http::Response::from_string("1\r\n00:00:01,000 --> 00:00:02,000\r\nChain\r\n"),
                    None => tiny_http::Response::from_string("").with_status_code(404),
                };
                let _ = r.respond(response);
            }
        });
        base
    }

    /// Answers the first request after `wait` with a redirect to `to`.
    fn jump(to: String, wait: Duration) -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                std::thread::sleep(wait);
                let location = tiny_http::Header::from_bytes("Location", to.as_str()).unwrap();
                let _ = r.respond(tiny_http::Response::from_string("").with_status_code(302).with_header(location));
            }
        });
        base
    }

    fn sub_addon() -> Vec<(String, String, String, Manifest)> {
        vec![candidate("Sub", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])]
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
        let mut names: Vec<&str> = asked.iter().map(|a| a.0.as_str()).collect();
        names.sort();
        assert_eq!(names, ["Every", "Shows"], "workers may answer in any order");
        assert_eq!(offers.iter().map(|o| (o.addon.as_str(), o.language.as_str(), o.name.as_str())).collect::<Vec<_>>(), [("Every", "en", "Every label"), ("Shows", "en", "Shows label")]);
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
        let calls = calls.lock().unwrap();
        let mut names: Vec<&str> = calls.iter().map(|c| c.0.as_str()).collect();
        names.sort();
        assert_eq!(names, ["Films", "Unfiltered"], "workers may answer in any order");
        assert!(calls.iter().all(|c| c.1.is_empty()), "no hash or size means no extras");
    }

    #[test]
    fn a_full_resource_without_prefixes_takes_any_id() {
        let s = SubtitleAddons::default();
        let all = vec![candidate("Any", vec![ManifestResource::Full { name: "subtitles".into(), types: vec!["series".into()], prefixes: vec![] }], &["series"], &["tt"])];
        let (offers, silent) = s.offer_list(all, |_: &String, _: &str, kind: &str, id: &str, _: &[(&str, &str)]| {
            assert_eq!((kind, id), ("series", "kitsu:123:1"));
            Ok(answer(json!([one("https://any.example/a.srt", "en", "Any")])))
        }, true, "kitsu:123:1", None, None);
        assert!(silent.is_empty());
        assert_eq!(offers.len(), 1, "a full resource with no idPrefixes is not limited by the manifest's prefixes");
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
    fn adding_or_removing_an_addon_changes_the_offers_and_old_tokens() {
        let s = SubtitleAddons::default();
        let (video, hash, size) = ("tt7", Some("h7"), Some(4242));
        let (offers, _) = s.offer_list(Vec::new(), |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| panic!("asked with no add-ons"), false, video, hash, size);
        assert!(offers.is_empty());
        let rows = json!([one("http://127.0.0.1:1/a.srt", "en", "A")]);
        let all = vec![candidate("Sub", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let (offers, _) = s.offer_list(all, move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, video, hash, size);
        assert_eq!(offers.len(), 1, "a new add-on is asked instead of the cached empty answer");
        let old = offers[0].id.clone();
        assert_eq!(s.fetch_offer(&old, &[]).unwrap_err(), "That subtitle add-on isn’t installed any more.");
        assert_eq!(s.fetch_offer(&old, &installed(&["Other"])).unwrap_err(), "That subtitle add-on isn’t installed any more.");
        let (offers, _) = s.offer_list(Vec::new(), |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| panic!("asked after removal"), false, video, hash, size);
        assert!(offers.is_empty(), "a removed add-on's cached offers are not returned again");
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
    fn a_bad_port_is_skipped_and_a_label_that_echoes_the_link_is_replaced() {
        let s = SubtitleAddons::default();
        let all = vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let echoed = "https://example.invalid/a.srt?token=fixture";
        let embedded = "https://example.invalid/b.srt?token=secret";
        let rows = json!([
            one("https://example.invalid:bad/a.srt", "en", "Bad port"),
            one(echoed, "en", echoed),
            { "id": "x", "url": embedded, "lang": "es", "label": format!("Spanish {embedded}") },
        ]);
        let (offers, silent) = s.offer_list(all, move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt1", None, None);
        assert!(silent.is_empty());
        assert_eq!(offers.iter().map(|o| (o.language.as_str(), o.name.as_str())).collect::<Vec<_>>(), [("en", "en"), ("es", "es")]);
        assert!(offers.iter().all(|o| !o.name.contains("token") && !o.name.contains("example.invalid")), "a link never becomes display text");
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
        // 4 MiB over chunked encoding is slow in a debug test build; the size check, not the clock, is what this checks.
        let s = SubtitleAddons::with(Duration::from_secs(5), Duration::from_secs(60));
        let urls = format!("{base}/good.srt|{base}/moved|{base}/away|{base}/big|{base}/junk|ftp://a.example/x.srt");
        let rows: Vec<Value> = urls.split('|').enumerate().map(|(i, u)| one(u, "en", &format!("Offer {i}"))).collect();
        let all = vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let (offers, silent) = s.offer_list(all, move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(json!(rows.clone()))), false, "tt9", None, None);
        assert!(silent.is_empty());
        assert_eq!(offers.len(), 5, "the FTP link is never offered");
        s.allow_local(&base);
        let inst = installed(&["A"]);
        let get = |i: usize| s.fetch_offer(&offers[i].id, &inst);
        assert_eq!(get(0).unwrap(), vec![(1.0, 2.5, "0,0,Default,,0,0,0,,Hello".to_string())]);
        assert_eq!(get(1).unwrap(), get(0).unwrap(), "a redirect within HTTP is followed");
        assert_eq!(get(2).unwrap_err(), "That subtitle address can’t be used.");
        assert_eq!(get(3).unwrap_err(), "That subtitle file is too large.");
        assert_eq!(get(4).unwrap_err(), "There’s nothing to show in that subtitle.");
        assert!(!get(2).unwrap_err().contains(base.as_str()) && !get(3).unwrap_err().contains(base.as_str()), "errors never carry the address");
    }

    #[test]
    fn a_query_redirect_stays_on_the_file() {
        let base = serve();
        let s = SubtitleAddons::with(Duration::from_secs(2), Duration::from_secs(60));
        let all = vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let rows = json!([one(&format!("{base}/subs/one.srt"), "en", "One")]);
        let (offers, _) = s.offer_list(all, move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt8", None, None);
        s.allow_local(&base);
        assert_eq!(s.fetch_offer(&offers[0].id, &installed(&["A"])).unwrap(), vec![(1.0, 2.5, "0,0,Default,,0,0,0,,Query".to_string())]);
    }

    #[test]
    fn a_fetch_uses_one_deadline_across_redirects() {
        let base = chain();
        let s = SubtitleAddons::with(Duration::from_millis(250), Duration::from_secs(60));
        let all = vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let rows = json!([one(&format!("{base}/r0"), "en", "Chain")]);
        let (offers, _) = s.offer_list(all, move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt4", None, None);
        s.allow_local(&base);
        assert_eq!(s.fetch_offer(&offers[0].id, &installed(&["A"])).unwrap_err(), "Couldn’t fetch that subtitle. Try again.");
    }

    #[test]
    fn a_long_run_of_opening_brackets_is_refused() {
        let base = serve();
        let s = SubtitleAddons::with(Duration::from_secs(2), Duration::from_secs(60));
        let all = vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let rows = json!([one(&format!("{base}/brackets"), "en", "Tags")]);
        let (offers, _) = s.offer_list(all, move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt3", None, None);
        s.allow_local(&base);
        let started = Instant::now();
        assert_eq!(s.fetch_offer(&offers[0].id, &installed(&["A"])).unwrap_err(), "That subtitle file has too many tags.");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_slow_file_times_out_and_an_expired_token_cannot_be_used_again() {
        let slow = slow();
        let s = SubtitleAddons::with(Duration::from_millis(120), Duration::from_millis(80));
        let all = || vec![candidate("A", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])];
        let inst = installed(&["A"]);
        let rows = json!([one(&format!("{slow}/late.srt"), "en", "Late")]);
        let (offers, _) = s.offer_list(all(), move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt5", None, None);
        s.allow_local(&slow);
        assert_eq!(s.fetch_offer(&offers[0].id, &inst).unwrap_err(), "Couldn’t fetch that subtitle. Try again.");
        let (fresh, _) = s.offer_list(all(), move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(json!([one("https://a.example/a.srt", "en", "A")]))), false, "tt6", None, None);
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(s.fetch_offer(&fresh[0].id, &inst).unwrap_err(), "That subtitle offer has expired. Look again.");
        // The old offer's answer is gone too, so asking again goes to the add-on afresh.
        let asked = Arc::new(Mutex::new(0));
        let count = asked.clone();
        let again = |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| { *count.lock().unwrap() += 1; Ok(answer(json!([one("https://a.example/b.srt", "en", "B")]))) };
        let (new, _) = s.offer_list(all(), again, false, "tt6", None, None);
        assert_eq!((asked.lock().unwrap().clone(), new.len()), (1, 1));
    }

    #[test]
    fn nothing_address_like_reaches_the_client_in_a_language_or_a_label() {
        let s = SubtitleAddons::default();
        let signed = "https://a.invalid/x?t=secret";
        let rows = json!([
            { "id": "x", "url": signed, "lang": signed },
            { "id": "x", "url": "https://a.invalid/y?t=secret", "lang": "en", "label": "https://a.invalid/y?t=secret" },
            { "id": "x", "url": "https://a.invalid/z", "lang": "en", "label": "a.invalid" },
            { "id": "x", "url": "https://a.invalid/w", "lang": "en", "label": "see a.b/c?d=e&f=g" },
            { "id": "x", "url": "https://a.invalid/v", "lang": "x".repeat(40) },
            { "id": "x", "url": "https://a.invalid/u", "lang": "FRE", "label": "Français" },
            { "id": "x", "url": "https://a.invalid/t", "lang": "Español" },
            { "id": "x", "url": "https://a.invalid/s", "lang": "chi-TW" },
        ]);
        let (offers, _) = s.offer_list(sub_addon(), move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt1", None, None);
        assert_eq!(offers.iter().map(|o| (o.language.as_str(), o.name.as_str())).collect::<Vec<_>>(), [("en", "en"), ("en", "en"), ("en", "en"), ("fr", "Français"), ("español", "español"), ("zh-tw", "zh-tw")]);
        assert!(offers.iter().all(|o| !o.language.contains(['/', ':', '?', '=', '&']) && !o.name.contains(['/', ':', '?', '=', '&'])));
    }

    #[test]
    fn two_lookups_at_once_share_one_flight_and_one_set_of_tokens() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
        let s = SubtitleAddons::default();
        let (go, calls) = (AtomicBool::new(false), AtomicUsize::new(0));
        let ask = |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| {
            calls.fetch_add(1, SeqCst);
            while !go.load(SeqCst) {
                std::thread::yield_now();
            }
            Ok(answer(json!([one("https://a.example/a.srt", "en", "A")])))
        };
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| s.offer_list(sub_addon(), &ask, false, "tt7", None, None));
            while calls.load(SeqCst) == 0 {
                std::thread::yield_now();
            }
            let second = scope.spawn(|| s.offer_list(sub_addon(), &ask, false, "tt7", None, None));
            while s.state.lock().unwrap().waiting == 0 {
                std::thread::yield_now();
            }
            go.store(true, SeqCst);
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_eq!(calls.load(SeqCst), 1, "the add-on is asked once");
        assert_eq!(first.0[0].id, second.0[0].id, "both clients hold the same token");
        let live = s.state.lock().unwrap().held.iter().flat_map(|h| &h.offers).any(|o| o.id == first.0[0].id);
        assert!(live && s.state.lock().unwrap().flying.is_empty(), "the token is kept and the flight is over");
    }

    #[test]
    fn a_token_stays_good_until_its_own_expiry_when_the_addons_change() {
        let base = serve();
        let s = SubtitleAddons::default();
        let rows = json!([one(&format!("{base}/good.srt"), "en", "A")]);
        let (old, _) = s.offer_list(sub_addon(), { let r = rows.clone(); move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(r.clone())) }, false, "tt2", None, None);
        s.allow_local(&base);
        let mut two = sub_addon();
        two.push(candidate("Sub2", vec![ManifestResource::Short("subtitles".into())], &["movie"], &[]));
        let (new, _) = s.offer_list(two, move |who: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(if who == "Sub2" { json!([one("https://b.example/b.srt", "en", "B")]) } else { rows.clone() })), false, "tt2", None, None);
        assert_eq!(new.len(), 2);
        assert!(s.fetch_offer(&old[0].id, &installed(&["Sub", "Sub2"])).is_ok(), "the first answer's token outlives a newer lookup for the same film");
    }

    #[test]
    fn a_decoder_gets_two_letter_codes_for_three_letter_ones() {
        let base = serve();
        let s = SubtitleAddons::with(Duration::from_secs(2), Duration::from_secs(60));
        let rows = json!([one(&format!("{base}/cafe.srt"), "ENG", "English"), one(&format!("{base}/rus.srt"), "rus", "Russian")]);
        let (offers, _) = s.offer_list(sub_addon(), move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt10", None, None);
        s.allow_local(&base);
        let inst = installed(&["Sub"]);
        assert_eq!(s.fetch_offer(&offers[0].id, &inst).unwrap()[0].2, "0,0,Default,,0,0,0,,Café");
        assert_eq!(s.fetch_offer(&offers[1].id, &inst).unwrap()[0].2, "0,0,Default,,0,0,0,,Привет");
        for (long, short) in [("fre", "fr"), ("ger", "de"), ("dut", "nl"), ("cze", "cs"), ("gre", "el"), ("rum", "ro"), ("slo", "sk"), ("chi", "zh"), ("per", "fa"), ("may", "ms"), ("alb", "sq"), ("arm", "hy"), ("baq", "eu"), ("bur", "my"), ("geo", "ka"), ("ice", "is"), ("mac", "mk"), ("wel", "cy"), ("tib", "bo"), ("fra", "fr"), ("deu", "de"), ("xyz", "xyz")] {
            assert_eq!(read::short_code(long), short);
        }
    }

    #[test]
    fn a_redirect_to_another_local_host_is_refused_before_connecting() {
        // The second server is another local authority; asking it at all is the fault.
        let other = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let other_base = format!("http://localhost:{}", other.server_addr().to_ip().unwrap().port());
        let hit = Arc::new(Mutex::new(false));
        let seen = hit.clone();
        std::thread::spawn(move || {
            for r in other.incoming_requests() {
                *seen.lock().unwrap() = true;
                let _ = r.respond(tiny_http::Response::from_string("1\r\n00:00:01,000 --> 00:00:02,000\r\nOther\r\n"));
            }
        });
        let first = jump(format!("{other_base}/x.srt"), Duration::from_millis(20));
        let s = SubtitleAddons::with(Duration::from_secs(2), Duration::from_secs(60));
        let rows = json!([one(&format!("{first}/a.srt"), "en", "A")]);
        let (offers, _) = s.offer_list(sub_addon(), move |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| Ok(answer(rows.clone())), false, "tt11", None, None);
        s.allow_local(&first);
        let started = Instant::now();
        assert_eq!(s.fetch_offer(&offers[0].id, &installed(&["Sub"])).unwrap_err(), "Couldn’t fetch that subtitle. Try again.");
        assert!(started.elapsed() < Duration::from_millis(1000), "a refused destination was not connected to: {:?}", started.elapsed());
        assert!(!*hit.lock().unwrap(), "the other local server was never asked");
    }

    #[test]
    fn one_subtitle_addon_is_asked_inline_and_many_share_the_bounded_workers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let s = SubtitleAddons::default();
        let caller = std::thread::current().id();
        let asked_on = Mutex::new(None);
        let only = sub_addon();
        let (offers, _) = s.offer_list(only, |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| {
            *asked_on.lock().unwrap() = Some(std::thread::current().id());
            Ok(answer(json!([one("https://a.example/a.srt", "en", "A")])))
        }, false, "tt0", None, None);
        assert_eq!(offers.len(), 1);
        assert_eq!(*asked_on.lock().unwrap(), Some(caller), "a single add-on needs no thread of its own");

        let many: Vec<_> = (0..12).map(|i| {
            candidate(&format!("Sub{i}"), vec![ManifestResource::Short("subtitles".into())], &["movie"], &[])
        }).collect();
        let (active, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let (offers, _) = s.offer_list(many, |_: &String, _: &str, _: &str, _: &str, _: &[(&str, &str)]| {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            for _ in 0..10_000 {
                std::thread::yield_now();
            }
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(answer(json!([one("https://a.example/b.srt", "en", "B")])))
        }, false, "tt1", None, None);
        assert_eq!(offers.len(), 1, "the same link from many add-ons is one offer");
        assert!(most.load(Ordering::SeqCst) <= 4, "no more asks at once than the quick-lookup workers: {}", most.load(Ordering::SeqCst));
    }
}
