//! Stremio add-ons: small web services the user pasted the address of. Asked for a film or an episode by its IMDb
//! id, one answers with the streams it has, and they join a title's other copies in Sources.
//!
//!  - GET  /api/addons: the add-ons, by name and host. Never the address: it often holds the user's own keys.
//!  - POST /api/addons/add {"address"}: any form of it people copy (https://, stremio://, its /configure page).
//!  - POST /api/addons/remove {"id"}
//!
//! They are kept in the account's "stremioAddons" setting ([{manifestUrl, name}]), which the Android app and the
//! server's panel read and write too.
//!
//! A stream's link can stop working after some hours, so it is never kept. Its media key says which stream it was
//! and the add-on is asked again: `add|<add-on>|movie:<tmdb>|<pick>` or `add|<add-on>|show:<tmdb>:<s>:<e>|<pick>`. The
//! pick is `<resolution>.<group>.<file>`; with no file it means "more of the same", which is how the next episode
//! follows (Stremio's bingeGroup). Add-on "any" with `h<height>` is the best stream there is.
//!
//! Opening a link can make a paid service start fetching it, so one is only opened to play or save it: not probed,
//! not measured.

use super::*;
use sha2::{Digest, Sha256};

const SETTING: &str = "stremioAddons";
/// How long an add-on's answer is used, and one with nothing in it.
const KEPT: Duration = Duration::from_secs(600);
const KEPT_EMPTY: Duration = Duration::from_secs(60);
/// How long one that didn't answer is left alone.
const LEFT_ALONE: Duration = Duration::from_secs(20);
pub(super) const ANY: &str = "any";

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Addon {
    pub id: String,
    pub name: String,
    /// The address up to "manifest.json", and what follows it.
    base: String,
    query: String,
    manifest: String,
}

/// One stream an add-on has.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Stream {
    pub pick: String,
    /// A link to play, or a torrent's magnet for TorrServer.
    url: Option<String>,
    pub magnet: Option<String>,
    pub hash: String,
    /// What the link wants to be asked with.
    headers: Vec<(String, String)>,
    pub version: String,
    pub file: String,
    pub quality: i32,
    pub size: Option<u64>,
    pub seeders: Option<u64>,
    /// The add-on's service hasn't got the file yet: playing it starts the fetching.
    pub waiting: bool,
    /// A playlist of pieces, which can be played but not saved.
    pub pieces: bool,
}

impl Stream {
    pub fn plays(&self) -> bool {
        self.url.is_some()
    }
    /// 4 = 4K … 0 = unknown.
    pub fn res(&self) -> u8 {
        super::sources::rank_quality(self.quality)
    }
    fn rank(&self, policy: SourcePolicy) -> (bool, (i64, i64, i64)) {
        (self.waiting, policy.rank(&self.file, self.quality as i64, None))
    }
}

/// The ones a list shows: an add-on can have over a hundred for one film, so its first dozen of each resolution (its
/// own order), and any in `also`.
pub(super) fn shown<'a>(streams: impl Iterator<Item = &'a Stream>, also: impl Fn(&Stream) -> bool) -> Vec<&'a Stream> {
    let mut of = [0; 5];
    streams.filter(|s| {
        let n = &mut of[s.res().min(4) as usize];
        *n += 1;
        *n <= 12 || also(s)
    }).collect()
}

/// A media key's parts.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Key {
    pub addon: String,
    pub show: bool,
    pub tmdb: i64,
    pub at: Option<(i64, i64)>,
    pub pick: String,
}

impl Key {
    pub fn parse(key: &str) -> Option<Key> {
        let mut parts = key.strip_prefix("add|")?.split('|');
        let (addon, title, pick) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || addon.is_empty() {
            return None;
        }
        let mut n = title.split(':');
        let show = match n.next()? {
            "movie" => false,
            "show" => true,
            _ => return None,
        };
        let n: Vec<i64> = n.map(|x| x.parse().ok()).collect::<Option<_>>()?;
        let (tmdb, at) = match (show, n.as_slice()) {
            (false, [id]) => (*id, None),
            (true, [id, s, e]) => (*id, Some((*s, *e))),
            _ => return None,
        };
        (tmdb > 0).then(|| Key { addon: addon.into(), show, tmdb, at, pick: pick.into() })
    }

    pub fn text(&self) -> String {
        match self.at {
            Some((s, e)) => format!("add|{}|show:{}:{s}:{e}|{}", self.addon, self.tmdb, self.pick),
            None => format!("add|{}|movie:{}|{}", self.addon, self.tmdb, self.pick),
        }
    }

    /// The best stream of any add-on.
    pub fn any(show: bool, tmdb: i64, at: Option<(i64, i64)>, policy: SourcePolicy) -> Key {
        Key { addon: ANY.into(), show, tmdb, at, pick: format!("h{}", policy.height) }
    }

    /// Another episode, from the same add-on in the same version.
    pub fn follow(&self, s: i64, e: i64) -> Key {
        let mut parts = self.pick.split('.');
        let pick = match (parts.next(), parts.next(), parts.next()) {
            (Some(res), Some(group), Some(_)) => format!("{res}.{group}."),
            _ => self.pick.clone(),
        };
        Key { at: Some((s, e)), pick, ..self.clone() }
    }

    /// Whether a set source means this copy too: the same file, or for a show the same version of another episode.
    pub fn same_copy(&self, other: &Key) -> bool {
        if (&self.addon, self.show, self.tmdb) != (&other.addon, other.show, other.tmdb) {
            return false;
        }
        let version = |k: &Key| k.pick.rsplit_once('.').map(|(v, _)| v.to_string());
        self.pick == other.pick || (self.show && self.at != other.at && version(self).is_some() && version(self) == version(other))
    }
}

fn short(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(5).map(|b| format!("{b:02x}")).collect()
}

/// The manifest address in whatever form it was copied.
fn address(input: &str) -> Result<String, String> {
    let bad = || "Paste the add-on’s address. It ends in manifest.json.".to_string();
    let mut text = input.trim().to_string();
    // A link into Stremio's own page carries the address inside.
    if let Some((_, inside)) = text.split_once("addon=") {
        text = crate::decode(inside.split('&').next().unwrap_or(""));
    }
    if let Some(rest) = text.strip_prefix("stremio://") {
        text = format!("https://{rest}");
    }
    if !(text.starts_with("http://") || text.starts_with("https://")) || text.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(bad());
    }
    let (path, query) = text.split_once('?').map_or((text.as_str(), ""), |(p, q)| (p, q));
    let path = path.split('#').next().unwrap_or(path).trim_end_matches('/');
    let path = path.strip_suffix("/manifest.json").or(path.strip_suffix("/configure")).unwrap_or(path);
    if path.split("://").nth(1).is_none_or(str::is_empty) {
        return Err(bad());
    }
    Ok(format!("{path}/manifest.json{}{query}", if query.is_empty() { "" } else { "?" }))
}

impl Addon {
    fn new(manifest: &str, name: &str) -> Option<Addon> {
        let (base, query) = manifest.split_once("/manifest.json")?;
        Some(Addon { id: short(manifest), name: name.trim().to_string(), base: base.into(), query: query.into(), manifest: manifest.into() })
    }
    fn host(&self) -> &str {
        self.base.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("").rsplit('@').next().unwrap_or("")
    }
}

fn list(core: &Core) -> Vec<Addon> {
    core.link.synced(|s| s.settings.get(SETTING).map(read_list).unwrap_or_default())
}

fn read_list(setting: &Value) -> Vec<Addon> {
    setting.as_array().into_iter().flatten().filter_map(|a| {
        // The Android app kept what was pasted.
        let manifest = address(a["manifestUrl"].as_str()?).ok()?;
        Addon::new(&manifest, a["name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or("Add-on"))
    }).collect()
}

/// An add-on's answer to one address. Errors never say the address: it can hold the user's keys.
fn ask(url: &str) -> Result<Value, String> {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout(Duration::from_secs(12)).user_agent("jaskTV").build()
    });
    let reply = match agent.get(url).call() {
        Ok(r) => r,
        // "I have nothing for that", as some say it.
        Err(ureq::Error::Status(404, _)) => return Ok(Value::Null),
        Err(ureq::Error::Status(code, _)) => return Err(format!("it answered with error {code}")),
        Err(_) => return Err("it didn’t answer".into()),
    };
    use std::io::Read;
    let mut body = Vec::new();
    reply.into_reader().take(8 << 20).read_to_end(&mut body).map_err(|_| "its answer stopped halfway".to_string())?;
    serde_json::from_slice(&body).map_err(|_| "its answer isn’t an add-on’s".to_string())
}

/// The name of the add-on a manifest describes, when it is one that has streams.
fn named(manifest: &Value) -> Result<String, String> {
    let name = manifest["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
    let (Some(name), Some(_)) = (name, manifest["id"].as_str()) else {
        return Err("There’s no Stremio add-on at that address.".into());
    };
    let streams = manifest["resources"].as_array().into_iter().flatten().any(|r| r == "stream" || r["name"] == "stream");
    if !streams {
        return Err(format!("{name} has no streams, only lists or subtitles, so there’s nothing from it to play."));
    }
    Ok(name.to_string())
}

/// What an add-on's answer has that can be played, each with a pick of its own.
fn read_streams(answer: &Value) -> Vec<Stream> {
    let mut out: Vec<Stream> = Vec::new();
    for s in answer["streams"].as_array().into_iter().flatten() {
        let text = |v: &Value| v.as_str().unwrap_or("").trim().to_string();
        let (name, hints) = (text(&s["name"]), &s["behaviorHints"]);
        let about = Some(text(&s["description"])).filter(|d| !d.is_empty()).unwrap_or_else(|| text(&s["title"]));
        let url = s["url"].as_str().map(str::trim).filter(|u| u.starts_with("http://") || u.starts_with("https://")).map(String::from);
        let hash = text(&s["infoHash"]).to_ascii_lowercase();
        let torrent = url.is_none() && hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        // The rest are pages on other sites and YouTube videos.
        if url.is_none() && !torrent {
            continue;
        }
        let path = url.as_deref().and_then(|u| u.split(['?', '#']).next()).unwrap_or("").to_ascii_lowercase();
        let pieces = path.ends_with(".m3u8") || path.ends_with(".mpd");
        let headers: Vec<(String, String)> = hints["proxyHeaders"]["request"].as_object().into_iter().flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .filter(|(k, v)| !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !v.contains(['\r', '\n']))
            .filter(|(k, _)| !["host", "range", "content-length", "connection"].contains(&k.to_ascii_lowercase().as_str()))
            .collect();
        // Its pieces would be asked for without the headers it needs.
        if pieces && !headers.is_empty() {
            continue;
        }
        let first = about.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
        // A renamed file says less of itself than the release it is from.
        let file = Some(text(&hints["filename"])).filter(|f| !f.is_empty() && (super::quality(f) > 0 || super::quality(&first) == 0))
            .or(Some(first).filter(|f| !f.is_empty()))
            .unwrap_or_else(|| name.replace('\n', " "));
        let all = format!("{file}\n{name}\n{about}");
        let quality = match super::quality(&file) { 0 => super::quality(&all), q => q };
        let label = super::sources::picture(&all).1;
        let res = super::sources::rank_quality(quality);
        let group = text(&hints["bingeGroup"]);
        let group = if group.is_empty() { "-".into() } else { short(&group) };
        let same = if torrent { format!("{hash}:{}", s["fileIdx"]) } else { format!("{}\n{file}", name.lines().next().unwrap_or("")) };
        let mut pick = format!("{res}.{group}.{}", short(&same));
        let twins = out.iter().filter(|o| o.pick == pick || o.pick.starts_with(&format!("{pick}~"))).count();
        if twins > 0 {
            pick = format!("{pick}~{twins}");
        }
        let magnet = torrent.then(|| {
            let mut m = format!("magnet:?xt=urn:btih:{hash}&dn={}", crate::search::enc(&file));
            for t in s["sources"].as_array().into_iter().flatten().filter_map(|t| t.as_str()?.strip_prefix("tracker:")).take(20) {
                m.push_str(&format!("&tr={}", crate::search::enc(t)));
            }
            m
        });
        out.push(Stream {
            pick, url, magnet, hash: if torrent { hash } else { String::new() }, headers,
            version: if quality > 0 { label } else { name.lines().last().unwrap_or("").trim().to_string() },
            size: hints["videoSize"].as_f64().filter(|n| *n > 0.0).map(|n| n as u64).or_else(|| jasktv_engine::release::size_in(&about)),
            seeders: jasktv_engine::release::seeders_in(&about),
            waiting: name.to_ascii_lowercase().contains("download]") || name.contains(['⏳', '⬇']),
            file, quality, pieces,
        });
    }
    out
}

/// The stream a key means among those there are now: the same file, else its version, else its resolution, else the best.
fn choose<'a>(streams: impl Iterator<Item = &'a Stream> + Clone, pick: &str) -> Option<&'a Stream> {
    let streams = streams.filter(|s| s.plays());
    let policy = SourcePolicy::for_height(pick.strip_prefix('h').and_then(|h| h.parse().ok()).unwrap_or(0));
    if let Some(s) = streams.clone().find(|s| s.pick == pick) {
        return Some(s);
    }
    let mut parts = pick.split('.');
    let (res, group) = (parts.next().unwrap_or(""), parts.next().filter(|g| *g != "-"));
    let ready = |s: &&Stream| !s.waiting;
    let of = |s: &Stream, n: usize| s.pick.split('.').nth(n).unwrap_or("").to_string();
    group.and_then(|g| streams.clone().find(|s| of(s, 0) == res && of(s, 1) == g))
        .or_else(|| streams.clone().filter(ready).find(|s| of(s, 0) == res))
        .or_else(|| streams.min_by_key(|s| s.rank(policy)))
}

/// How old an answer may be when a link from it is asked for again: it may have died, and that is why.
const AGAIN: Duration = Duration::from_secs(20);

/// None: it didn't answer.
type Kept = HashMap<String, (Instant, Option<Arc<Vec<Stream>>>)>;

#[derive(Default)]
pub(super) struct Addons {
    kept: Mutex<Kept>,
    /// The keys a link was given for, and when.
    given: Mutex<HashMap<String, Instant>>,
}

/// What the add-ons have of one film or episode.
#[derive(Default)]
pub(super) struct Found {
    pub streams: Vec<(Addon, Arc<Vec<Stream>>)>,
    /// Those that didn't answer.
    pub silent: Vec<String>,
    /// Whether all were asked (or their last answers still stand).
    pub whole: bool,
}

impl Addons {
    pub(super) fn has(&self, core: &Core) -> bool {
        !list(core).is_empty()
    }

    /// The streams of a film or an episode. `ask`: also from add-ons whose answer isn't kept, all at once.
    pub(super) fn find(&self, core: &Core, show: bool, tmdb: i64, at: Option<(i64, i64)>, ask: bool) -> Found {
        self.find_in(list(core), show, tmdb, at, ask, || details(core, show, tmdb).and_then(|d| d["imdb"].as_str().map(String::from)))
    }

    fn find_in(&self, addons: Vec<Addon>, show: bool, tmdb: i64, at: Option<(i64, i64)>, ask: bool, imdb: impl FnOnce() -> Option<String>) -> Found {
        let mut found = Found { whole: true, ..Default::default() };
        if addons.is_empty() || (show && at.is_none()) {
            return found;
        }
        let place = |a: &Addon| format!("{}|{show}|{tmdb}|{at:?}", a.id);
        let held: Vec<_> = {
            let mut kept = self.kept.lock().unwrap();
            kept.retain(|_, (since, s)| since.elapsed() < match s {
                None => LEFT_ALONE,
                Some(s) if s.is_empty() => KEPT_EMPTY,
                Some(_) => KEPT,
            });
            addons.iter().map(|a| kept.get(&place(a)).map(|(_, s)| s.clone())).collect()
        };
        if held.iter().all(Option::is_some) || !ask {
            for (a, held) in addons.into_iter().zip(held) {
                match held {
                    Some(Some(s)) => found.streams.push((a, s)),
                    Some(None) => found.silent.push(a.name),
                    None => found.whole = false,
                }
            }
            return found;
        }
        // No IMDb id: nothing to ask with.
        let Some(imdb) = imdb() else { return found };
        let id = at.map_or(imdb.clone(), |(s, e)| format!("{imdb}:{s}:{e}"));
        let answers: Vec<Result<Arc<Vec<Stream>>, String>> = std::thread::scope(|scope| {
            let jobs: Vec<_> = addons.iter().zip(&held).map(|(a, held)| {
                let id = &id;
                scope.spawn(move || {
                    if let Some(known) = held {
                        return known.clone().ok_or_else(String::new);
                    }
                    let kind = if show { "series" } else { "movie" };
                    self::ask(&format!("{}/stream/{kind}/{id}.json{}", a.base, a.query)).map(|v| Arc::new(read_streams(&v)))
                })
            }).collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("it couldn’t be read".into()))).collect()
        });
        let mut kept = self.kept.lock().unwrap();
        for (a, answer) in addons.into_iter().zip(answers) {
            match answer {
                Ok(s) => {
                    kept.entry(place(&a)).or_insert_with(|| (Instant::now(), Some(s.clone())));
                    found.streams.push((a, s));
                }
                Err(why) => {
                    if !why.is_empty() {
                        eprintln!("api: add-on {}: {why}", a.name);
                    }
                    kept.entry(place(&a)).or_insert_with(|| (Instant::now(), None));
                    found.silent.push(a.name);
                }
            }
        }
        found
    }

    /// The link a key plays from now, and what to ask it with. The add-on is asked again when its answer is old.
    pub(super) fn link(&self, core: &Core, key: &str) -> Option<(String, Vec<(String, String)>)> {
        let before = {
            let mut given = self.given.lock().unwrap();
            given.retain(|_, at| at.elapsed() < KEPT);
            given.insert(key.to_string(), Instant::now())
        };
        let key = Key::parse(key)?;
        if before.is_some() {
            let title = format!("|{}|{}|{:?}", key.show, key.tmdb, key.at);
            self.kept.lock().unwrap().retain(|place, (since, _)| !place.ends_with(&title) || since.elapsed() < AGAIN);
        }
        let addons = list(core);
        let (own, others): (Vec<Addon>, Vec<Addon>) = addons.into_iter().partition(|a| a.id == key.addon);
        // Its own add-on first. The others when that one is gone, or has nothing any more.
        [own, others].into_iter().find_map(|some| {
            let found = self.find_in(some, key.show, key.tmdb, key.at, true, || details(core, key.show, key.tmdb).and_then(|d| d["imdb"].as_str().map(String::from)));
            let s = choose(found.streams.iter().flat_map(|(_, s)| s.iter()), &key.pick)?;
            Some((s.url.clone()?, s.headers.clone()))
        })
    }

    pub(super) fn status(&self, core: &Core) -> Value {
        json!({ "addons": list(core).iter().map(|a| json!({ "id": a.id, "name": a.name, "host": a.host() })).collect::<Vec<_>>(),
            // They are asked by IMDb id, which comes from TMDB.
            "tmdb": !core.tmdb_key().is_empty() })
    }

    pub(super) fn action(&self, core: &Core, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
        let done: Result<(), String> = (|| {
            let mut addons = list(core);
            match action {
                "add" => {
                    let manifest = address(v["address"].as_str().unwrap_or(""))?;
                    let answer = ask(&manifest).map_err(|e| format!("Couldn’t add that add-on: {e}."))?;
                    let addon = Addon::new(&manifest, &named(&answer)?).ok_or("That address can’t be used.")?;
                    addons.retain(|a| a.id != addon.id);
                    addons.push(addon);
                }
                "remove" => addons.retain(|a| v["id"] != a.id.as_str()),
                _ => return Err("unknown action".into()),
            }
            let rows: Vec<Value> = addons.iter().map(|a| json!({ "manifestUrl": a.manifest, "name": a.name })).collect();
            core.link.put_and_share("st", SETTING, json!(rows), |r| core.lan.share(r))
        })();
        match done {
            Ok(()) => (200, self.status(core)),
            Err(e) => (400, json!({ "error": e })),
        }
    }

    /// Passes a stream on that must be asked for with headers a player isn't given.
    pub(super) fn serve(&self, request: tiny_http::Request, url: &str, headers: &[(String, String)]) {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let agent = AGENT.get_or_init(|| {
            ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(6)).timeout_read(Duration::from_secs(30)).build()
        });
        let mut ask = agent.request(request.method().as_str(), url).set("Accept-Encoding", "identity");
        for (name, value) in headers {
            ask = ask.set(name, value);
        }
        for name in ["Range", "If-Range"] {
            if let Some(h) = request.headers().iter().find(|h| h.field.equiv(name)) {
                ask = ask.set(name, h.value.as_str());
            }
        }
        let reply = match ask.call() {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(_) => {
                let _ = request.respond(tiny_http::Response::empty(502));
                return;
            }
        };
        let status = reply.status();
        if !matches!(status, 200 | 206 | 416) {
            let _ = request.respond(tiny_http::Response::empty(if status == 404 { 404 } else { 502 }));
            return;
        }
        let length = reply.header("Content-Length").and_then(|v| v.parse::<usize>().ok());
        let headers = ["Content-Type", "Content-Range", "Accept-Ranges"].into_iter()
            .filter_map(|name| tiny_http::Header::from_bytes(name, reply.header(name)?).ok()).collect();
        let reply = tiny_http::Response::new(tiny_http::StatusCode(status), headers, reply.into_reader(), length, None);
        crate::library::on_its_own(request, move |request| {
            let _ = request.respond(reply);
        });
    }
}

/// The positions of one title's add-on copies, the newest of each episode (or the film's), with its key.
pub(super) fn positions_of(positions: &serde_json::Map<String, Value>, show: bool, tmdb: i64) -> HashMap<Option<(i64, i64)>, (Key, Value)> {
    let mut out: HashMap<Option<(i64, i64)>, (Key, Value)> = HashMap::new();
    for (key, p) in positions.iter().filter(|(k, _)| k.starts_with("add|")) {
        let Some(key) = Key::parse(key).filter(|k| k.show == show && k.tmdb == tmdb) else { continue };
        let newer = out.get(&key.at).is_none_or(|(_, old)| p["t"].as_i64() > old["t"].as_i64());
        if newer {
            out.insert(key.at, (key, p.clone()));
        }
    }
    out
}

/// A show's episodes that have been on, from TMDB, each to be played from an add-on: where it was played from
/// before, else as `follow` was, else the best there is. Without the specials.
pub(super) fn episodes(core: &Core, tmdb: i64, positions: &serde_json::Map<String, Value>, follow: Option<&Key>, policy: SourcePolicy) -> Vec<Value> {
    let Some(show) = super::tmdb(core, &format!("tv/{tmdb}"), SHOW_QUERY) else { return vec![] };
    let seasons: Vec<i64> = show["seasons"].as_array().into_iter().flatten().filter_map(|s| s["season_number"].as_i64()).filter(|n| *n > 0).collect();
    let answers: Vec<Value> = std::thread::scope(|scope| {
        // TMDB gives up to twenty at once.
        let jobs: Vec<_> = seasons.chunks(20).map(|some| {
            let ask = some.iter().map(|n| format!("season/{n}")).collect::<Vec<_>>().join(",");
            scope.spawn(move || super::tmdb(core, &format!("tv/{tmdb}"), &format!("append_to_response={ask}")))
        }).collect();
        jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
    });
    let today = time::OffsetDateTime::from_unix_timestamp(now_ms() / 1000).map(|t| t.date().to_string()).unwrap_or_default();
    let lists: Vec<(i64, &Value)> = seasons.iter().filter_map(|n| Some((*n, answers.iter().find_map(|a| a.get(format!("season/{n}")))?))).collect();
    list_episodes(tmdb, &lists, &positions_of(positions, true, tmdb), follow, policy, &today)
}

fn list_episodes(tmdb: i64, seasons: &[(i64, &Value)], known: &HashMap<Option<(i64, i64)>, (Key, Value)>, follow: Option<&Key>, policy: SourcePolicy, today: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for (s, season) in seasons {
        for e in season["episodes"].as_array().into_iter().flatten() {
            let Some(n) = e["episode_number"].as_i64() else { continue };
            if e["air_date"].as_str().is_none_or(|d| d.is_empty() || d > today) {
                continue;
            }
            let had = known.get(&Some((*s, n)));
            let key = had.map(|(k, _)| k.clone()).or_else(|| follow.map(|k| k.follow(*s, n))).unwrap_or_else(|| Key::any(true, tmdb, Some((*s, n)), policy));
            out.push(json!({ "season": s, "episode": n, "label": format!("S{s} E{n}"), "name": e["name"], "origin": "addon",
                "overview": e["overview"].as_str().filter(|o| !o.trim().is_empty()), "still": img(e["still_path"].as_str(), "w300"),
                "url": "", "mediaKey": key.text(), "position": had.map(|(_, p)| p) }));
        }
    }
    out
}

/// A film's row among its copies, to be played from an add-on.
pub(super) fn film_copy(tmdb: i64, positions: &serde_json::Map<String, Value>, set: Option<&Key>, policy: SourcePolicy) -> Value {
    let had = positions_of(positions, false, tmdb).remove(&None);
    let key = set.cloned().or(had.as_ref().map(|(k, _)| k.clone())).unwrap_or_else(|| Key::any(false, tmdb, None, policy));
    let position = had.map(|(_, p)| p);
    json!({ "label": "Add-on", "url": "", "mediaKey": key.text(), "quality": 0, "position": position, "name": "", "provider": "Add-ons",
        "origin": "addon", "ext": "", "added": 0, "version": "" })
}

#[cfg(test)]
#[path = "addons_tests.rs"]
mod tests;
