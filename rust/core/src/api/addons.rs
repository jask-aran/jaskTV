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
//!
//! What a key names is a source; the files behind it are its copies, and often the first won't play. An add-on seldom
//! says so with an error: it sends a clip of half a minute or two with the reason written on it. So a copy is looked at
//! before a player is sent to it, and the next one is tried until one is a film ([`Addons::link`]). How each did is
//! remembered on this machine.
//!
//!  - GET  /api/addons/opened?k=: which copy a key opened, and what to say when it isn't the one asked for.
//!  - POST /api/addons/next {"k", "why"}: the copy it opened won't do; whether opening the key again gives another.
//!  - POST /api/addons/played {"k"}: it plays well.
//!  - POST /api/addons/limit {"gb"}: the largest film to pick by itself, 0 for any.

use super::*;
use sha2::{Digest, Sha256};

const SETTING: &str = "stremioAddons";
/// How long an add-on's answer is used, and one with nothing in it.
const KEPT: Duration = Duration::from_secs(600);
const KEPT_EMPTY: Duration = Duration::from_secs(60);
/// How long one that didn't answer is left alone.
const LEFT_ALONE: Duration = Duration::from_secs(20);
pub(super) const ANY: &str = "any";
/// The account's setting for the largest file picked without being asked for, in GB for a film; an episode's is half.
const LARGEST: &str = "stremioLargestGb";
/// How long finding a copy that plays may take, the add-ons' answers included, and one look at a copy.
const FIND: Duration = Duration::from_secs(17);
const LOOK: Duration = Duration::from_secs(8);
/// A file under this is no film but an add-on's clip that says why there is none (those seen are under 1 MB).
const CLIP: u64 = 16 << 20;
/// How long a copy that was looked at is handed out again without another look: a player asks several times.
const SAME: Duration = Duration::from_secs(30);
/// How many copies' results are remembered.
const REMEMBERED: usize = 3000;

/// How a copy did when it was last opened.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Did {
    Played,
    /// Its service won't give it out any more.
    Refused,
    /// Its service is still fetching it.
    Fetching,
    Broken,
    /// The user wanted another, or this device can't play it.
    Passed,
    /// Its service lets the account in no more, or has had enough of it: nothing to do with the copy.
    Account,
}

impl Did {
    const ALL: [Did; 6] = [Did::Played, Did::Refused, Did::Fetching, Did::Broken, Did::Passed, Did::Account];
    pub fn word(self) -> &'static str {
        match self {
            Did::Played => "played",
            Did::Refused => "refused",
            Did::Fetching => "fetching",
            Did::Broken => "broken",
            Did::Passed => "passed",
            Did::Account => "account",
        }
    }
    /// How long it counts, in milliseconds.
    fn lasts(self) -> i64 {
        const MINUTE: i64 = 60_000;
        match self {
            Did::Played => 90 * 24 * 60 * MINUTE,
            Did::Refused => 3 * 24 * 60 * MINUTE,
            Did::Passed => 24 * 60 * MINUTE,
            Did::Broken => 10 * MINUTE,
            Did::Fetching => 2 * MINUTE,
            Did::Account => 0,
        }
    }
    fn bad(self) -> bool {
        self != Did::Played
    }
}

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
    /// A playlist of pieces.
    pub pieces: bool,
    /// Of a kind that can be played but not saved.
    pub unsaved: bool,
}

impl Stream {
    pub fn plays(&self) -> bool {
        self.url.is_some()
    }
    /// 4 = 4K … 0 = unknown.
    pub fn res(&self) -> u8 {
        super::sources::rank_quality(self.quality)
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

/// A torrent's place in a key: `tor|<title>|<its hash>`, where an add-on's is `add|<add-on>|<title>|<its stream>`. Both say
/// what is played from them, which is all that where you were in it, what comes next and a set source go by.
const TORRENT: &str = "tor";
/// A torrent's pick for the episode after one from that torrent: the same if it's in there, else the best there is.
const AFTER: &str = "after.";

/// Whether opening it takes something from others (a paid service's work, a search): not for a look.
pub(super) fn opens_for_play_only(key: &str) -> bool {
    key.starts_with("add|") || key.starts_with("tor|")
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
        let mut parts = if key.starts_with("tor|") { key } else { key.strip_prefix("add|")? }.split('|');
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
        let from = if self.torrent() { TORRENT.to_string() } else { format!("add|{}", self.addon) };
        match self.at {
            Some((s, e)) => format!("{from}|show:{}:{s}:{e}|{}", self.tmdb, self.pick),
            None => format!("{from}|movie:{}|{}", self.tmdb, self.pick),
        }
    }

    pub fn of_torrent(show: bool, tmdb: i64, at: Option<(i64, i64)>, hash: &str) -> Key {
        Key { addon: TORRENT.into(), show, tmdb, at, pick: hash.into() }
    }

    pub fn torrent(&self) -> bool {
        self.addon == TORRENT
    }

    /// Whichever torrent of the same title will stream best.
    pub fn best_torrent(&self) -> Key {
        Key { addon: TORRENT.into(), pick: AFTER.into(), ..self.clone() }
    }

    /// A torrent's hash, and whether the episode may not be in it.
    pub fn hash(&self) -> (&str, bool) {
        self.pick.strip_prefix(AFTER).map_or((&self.pick, false), |h| (h, true))
    }

    /// The best stream of any add-on.
    pub fn any(show: bool, tmdb: i64, at: Option<(i64, i64)>, policy: SourcePolicy) -> Key {
        Key { addon: ANY.into(), show, tmdb, at, pick: format!("h{}", policy.height) }
    }

    /// One add-on's stream of the same title.
    fn copy(&self, addon: &Addon, s: &Stream) -> String {
        Key { addon: addon.id.clone(), pick: s.pick.clone(), ..self.clone() }.text()
    }

    pub fn origin(&self) -> &'static str {
        if self.torrent() { "torrent" } else { "addon" }
    }

    /// Whether it names one file, which someone chose.
    fn exact(&self) -> bool {
        self.pick.split('.').nth(2).is_some_and(|f| !f.is_empty())
    }

    /// Another episode, from the same add-on in the same version.
    pub fn follow(&self, s: i64, e: i64) -> Key {
        if self.torrent() {
            return Key { at: Some((s, e)), pick: format!("{AFTER}{}", self.hash().0), ..self.clone() };
        }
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
        if self.torrent() {
            return self.hash().0 == other.hash().0;
        }
        let version = |k: &Key| k.pick.rsplit_once('.').map(|(v, _)| v.to_string());
        self.pick == other.pick || (self.show && self.at != other.at && version(self).is_some() && version(self) == version(other))
    }
}

pub(super) fn short(text: &str) -> String {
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

/// Those, and core's own with the films that are free to watch.
fn every(core: &Core, show: bool, tmdb: i64) -> Vec<Addon> {
    let mut all = list(core);
    if !show && crate::free::film(tmdb).is_some() && core.link.synced(crate::free::on) {
        all.push(Addon { id: crate::free::ADDON.into(), name: "Free to watch".into(), base: String::new(), query: String::new(), manifest: String::new() });
    }
    all
}

/// The free film's one stream.
fn free(tmdb: i64) -> Vec<Stream> {
    crate::free::film(tmdb).into_iter().map(|f| Stream {
        pick: format!("{}.-.{}", super::sources::rank_quality(crate::free::sharpness(f.height)), short(&f.url)), url: Some(f.url.clone()), version: f.licence.clone(),
        file: f.title.clone(), quality: crate::free::sharpness(f.height), ..Default::default()
    }).collect()
}

/// The largest file to pick without being asked for it.
pub(super) fn largest(core: &Core, show: bool) -> Option<u64> {
    let gb = core.link.synced(|s| s.settings.get(LARGEST).and_then(Value::as_u64)).filter(|n| *n > 0)?;
    Some(gb * 1_000_000_000 / if show { 2 } else { 1 })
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
            file, quality, pieces, unsaved: path.ends_with(".mpd"),
        });
    }
    out
}

/// One of the copies a key can open.
struct Candidate<'a> {
    addon: &'a Addon,
    stream: &'a Stream,
    /// Its own key.
    key: String,
}

/// The copies a key can open, the first to try first: the very file, the same version of it, then what fits the screen
/// and the size the user allows, the best first and one that has played before others like it. Not one that did badly
/// lately, nor one its service hasn't got, unless it's the file asked for.
fn copies<'a>(found: &'a [(Addon, Arc<Vec<Stream>>)], key: &Key, largest: Option<u64>, did: impl Fn(&str) -> Option<Did>) -> Vec<Candidate<'a>> {
    let mut parts = key.pick.split('.');
    let (res, group) = (parts.next().unwrap_or(""), parts.next().filter(|g| *g != "-"));
    // A version's next best is as good or less, not more than its screen or its line was chosen for.
    let height = match res.strip_prefix('h') {
        Some(h) => h.parse().unwrap_or(0),
        None => match res { "4" => 2160, "3" => 1080, "2" => 720, "1" => 480, _ => 0 },
    };
    let policy = SourcePolicy::for_height(height);
    let mut out = Vec::new();
    for (addon, streams) in found {
        for stream in streams.iter().filter(|s| s.plays()) {
            let own = key.copy(addon, stream);
            let exact = addon.id == key.addon && stream.pick == key.pick;
            let was = did(&own);
            if was.is_some_and(Did::bad) || (stream.waiting && !exact) {
                continue;
            }
            let of = |n: usize| stream.pick.split('.').nth(n);
            let version = addon.id == key.addon && group.is_some() && of(0) == Some(res) && of(1) == group;
            let (language, tier, distance) = policy.rank(&stream.file, stream.quality as i64, None);
            let rank = (!exact, !version, language, over(stream, largest), tier, distance, was != Some(Did::Played));
            out.push((rank, Candidate { addon, stream, key: own }));
        }
    }
    out.sort_by_key(|(rank, _)| *rank);
    out.into_iter().map(|(_, c)| c).collect()
}

/// Larger than the user wants picked for them. One that doesn't say isn't.
pub(super) fn over(s: &Stream, largest: Option<u64>) -> bool {
    largest.zip(s.size).is_some_and(|(most, size)| size > most)
}

/// What a link leads to.
enum Look {
    /// Where the film is, past any redirects.
    Film(String),
    Not(Did),
}

/// Where a redirect from `from` leads. None: nowhere a film could be.
pub(super) fn redirect(from: &str, to: &str) -> Option<String> {
    if to.starts_with("http://") || to.starts_with("https://") {
        return Some(to.to_string());
    }
    let (scheme, rest) = from.split_once("://")?;
    let path = rest.split(['?', '#']).next()?;
    if let Some(host) = to.strip_prefix("//") {
        return Some(format!("{scheme}://{host}"));
    }
    let host = path.split('/').next()?;
    if to.starts_with('/') {
        return Some(format!("{scheme}://{host}{to}"));
    }
    if to.is_empty() || to.split(['/', '?']).next().is_some_and(|p| p.contains(':')) {
        return None;
    }
    let folder = path.rsplit_once('/').map_or(host, |(folder, _)| folder);
    Some(format!("{scheme}://{folder}/{to}"))
}

/// Why there is a clip and no film: the add-ons name it in the file's name ("failed_infringement_v3.mp4").
fn clip(url: &str) -> Did {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if says(&["downloading"]) {
        Did::Fetching
    } else if says(&["access", "limit", "payment", "401", "402", "403", "429"]) {
        Did::Account
    } else if says(&["infring", "legal", "unavailable", "rar", "too_big", "no_matching"]) {
        Did::Refused
    } else {
        Did::Broken
    }
}

/// Asks for the first byte of a link, and says from the answer alone whether it's a film. What a failure says is never
/// passed on: it holds the address.
fn look(s: &Stream, time: Duration) -> Look {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(5)).user_agent("jaskTV").build());
    let until = Instant::now() + time;
    let Some(mut at) = s.url.clone() else { return Look::Not(Did::Broken) };
    for _ in 0..6 {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let mut ask = agent.get(&at).timeout(left).set("Accept-Encoding", "identity").set("Range", "bytes=0-0");
        for (name, value) in &s.headers {
            ask = ask.set(name, value);
        }
        let r = match ask.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(code, _)) => return Look::Not(match code {
                404 | 410 | 451 => Did::Refused,
                401 | 402 | 429 => Did::Account,
                _ => Did::Broken,
            }),
            Err(_) => return Look::Not(Did::Broken),
        };
        if (300..400).contains(&r.status()) {
            match r.header("Location").and_then(|to| redirect(&at, to.trim())) {
                Some(to) => at = to,
                None => return Look::Not(Did::Broken),
            }
            continue;
        }
        let kind = r.header("Content-Type").unwrap_or("").to_ascii_lowercase();
        if s.pieces || kind.contains("mpegurl") || kind.contains("dash+xml") {
            return Look::Film(at);
        }
        if kind.starts_with("text/") || kind.starts_with("application/json") {
            return Look::Not(Did::Broken);
        }
        let size = if r.status() == 206 { r.header("Content-Range").and_then(|c| c.rsplit_once('/')).map(|c| c.1) } else { r.header("Content-Length") };
        // One that gives no size is taken at its word.
        return match size.and_then(|n| n.trim().parse::<u64>().ok()) {
            // A short film is small too, and then the add-on says about as much.
            Some(n) if n < CLIP && !s.size.is_some_and(|said| said / 2 <= n && n / 2 <= said) => Look::Not(clip(&at)),
            _ => Look::Film(at),
        };
    }
    Look::Not(Did::Broken)
}

fn resolution_name(res: u8) -> &'static str {
    match res {
        4 => "4K",
        3 => "1080p",
        2 => "720p",
        1 => "SD",
        _ => "",
    }
}

/// What to tell someone who gets `got`. `asked`: the file they chose and how it did; else `top` is the best there was.
fn say(asked: Option<(u8, Option<Did>)>, top: u8, got: u8) -> Option<String> {
    let name = resolution_name(got);
    if let Some((res, did)) = asked {
        let why = match did {
            Some(Did::Refused) => "That copy was removed by its service.",
            Some(Did::Fetching) => "That copy is still being fetched by its service.",
            Some(Did::Account) => "That add-on couldn’t get into its service.",
            Some(Did::Passed) => "",
            Some(_) => "That copy didn’t open.",
            None => "That copy isn’t there any more.",
        };
        let now = match name {
            "" => "This is another one.".to_string(),
            n if res == got => format!("This is another {n} copy."),
            n => format!("This one is {n}."),
        };
        return Some(format!("{why} {now}").trim().to_string());
    }
    (got < top && got > 0).then(|| format!("No {} copy would play, so this one is {name}.", resolution_name(top)))
}

/// How old an answer may be when a link from it is asked for again: it may have died, and that is why.
const AGAIN: Duration = Duration::from_secs(20);

/// None: it didn't answer.
type Kept = HashMap<String, (Instant, Option<Arc<Vec<Stream>>>)>;

/// What a key opened.
#[derive(Clone)]
struct Open {
    url: String,
    headers: Vec<(String, String)>,
    /// Its own key.
    copy: String,
    /// What to say of it.
    note: Option<String>,
}

struct Given {
    at: Instant,
    /// Why there is nothing, when there isn't.
    open: Result<Open, String>,
}

/// One key's, so that a second to ask waits for the first's answer.
type Slot = Arc<Mutex<Option<Given>>>;

#[derive(Default)]
pub(super) struct Addons {
    kept: Mutex<Kept>,
    given: Mutex<HashMap<String, Slot>>,
    /// How copies did, by their own keys, and since when.
    did: Mutex<HashMap<String, (i64, Did)>>,
    file: Option<PathBuf>,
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
    /// With what is remembered in `dir`.
    pub(super) fn at(dir: &std::path::Path) -> Self {
        let file = dir.join("addon-copies.json");
        let saved: HashMap<String, (i64, String)> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let did = saved.into_iter().filter_map(|(k, (t, w))| Some((k, (t, *Did::ALL.iter().find(|d| d.word() == w)?)))).collect();
        Addons { did: Mutex::new(did), file: Some(file), ..Default::default() }
    }

    /// How a copy did, while that still counts.
    pub(super) fn did(&self, copy: &str) -> Option<Did> {
        let (t, did) = *self.did.lock().unwrap().get(copy)?;
        (crate::link::now_ms() - t < did.lasts()).then_some(did)
    }

    fn note(&self, copy: &str, did: Did) {
        if did == Did::Account {
            return;
        }
        let mut all = self.did.lock().unwrap();
        let now = crate::link::now_ms();
        all.insert(copy.to_string(), (now, did));
        if all.len() > REMEMBERED {
            all.retain(|_, (t, d)| now - *t < d.lasts());
            let mut times: Vec<i64> = all.values().map(|(t, _)| *t).collect();
            times.sort_unstable();
            if times.len() > REMEMBERED {
                let oldest = times[times.len() - REMEMBERED * 3 / 4];
                all.retain(|_, (t, _)| *t >= oldest);
            }
        }
        let Some(file) = &self.file else { return };
        let saved: HashMap<&String, (i64, &str)> = all.iter().map(|(k, (t, d))| (k, (*t, d.word()))).collect();
        let tmp = file.with_extension("json.tmp");
        if serde_json::to_vec(&saved).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
            let _ = std::fs::rename(&tmp, file);
        }
    }

    pub(super) fn has(&self, core: &Core) -> bool {
        !list(core).is_empty()
    }

    /// Whether a title may have something from one, the free films included.
    pub(super) fn may_have(&self, core: &Core, show: bool, tmdb: i64) -> bool {
        !every(core, show, tmdb).is_empty()
    }

    /// The streams of a film or an episode. `ask`: also from add-ons whose answer isn't kept, all at once.
    pub(super) fn find(&self, core: &Core, show: bool, tmdb: i64, at: Option<(i64, i64)>, ask: bool) -> Found {
        self.find_in(every(core, show, tmdb), show, tmdb, at, ask, || details(core, show, tmdb).and_then(|d| d["imdb"].as_str().map(String::from)))
    }

    fn find_in(&self, addons: Vec<Addon>, show: bool, tmdb: i64, at: Option<(i64, i64)>, ask: bool, imdb: impl FnOnce() -> Option<String>) -> Found {
        let mut found = Found { whole: true, ..Default::default() };
        let (own, addons): (Vec<Addon>, Vec<Addon>) = addons.into_iter().partition(|a| a.id == crate::free::ADDON);
        found.streams.extend(own.into_iter().map(|a| (a, Arc::new(free(tmdb)))));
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

    /// The link a key plays from now, and what to ask it with: the first of its copies that is a film. The add-on is
    /// asked again when its answer is old.
    pub(super) fn link(&self, core: &Core, key: &str) -> Option<(String, Vec<(String, String)>)> {
        let title = Key::parse(key)?;
        // The address behind the add-on's own may be only for whoever asked, so another device gets the add-on's.
        let here = core.link.in_app();
        let imdb = || details(core, title.show, title.tmdb).and_then(|d| d["imdb"].as_str().map(String::from));
        self.open(every(core, title.show, title.tmdb), &title, largest(core, title.show), here, &imdb, &look)
    }

    /// `look`: how a link is looked at; a test has its own.
    fn open(&self, addons: Vec<Addon>, key: &Key, largest: Option<u64>, here: bool, imdb: &dyn Fn() -> Option<String>,
        look: &dyn Fn(&Stream, Duration) -> Look) -> Option<(String, Vec<(String, String)>)> {
        let slot = self.slot(&key.text());
        let mut slot = slot.lock().unwrap();
        if let Some(g) = &*slot {
            let age = g.at.elapsed();
            match &g.open {
                // Each piece of one that needs headers is asked for through here.
                Ok(o) if age < if o.headers.is_empty() { SAME } else { KEPT } => return Some((o.url.clone(), o.headers.clone())),
                Err(_) if age < Duration::from_secs(5) => return None,
                _ => {}
            }
            // The link may have died, and that is why it's asked for again.
            if age < KEPT {
                let title = format!("|{}|{}|{:?}", key.show, key.tmdb, key.at);
                self.kept.lock().unwrap().retain(|place, (since, _)| !place.ends_with(&title) || since.elapsed() < AGAIN);
            }
        }
        let open = self.first_film(addons, key, largest, here, imdb, look);
        let out = open.as_ref().ok().map(|o| (o.url.clone(), o.headers.clone()));
        *slot = Some(Given { at: Instant::now(), open });
        out
    }

    fn slot(&self, key: &str) -> Slot {
        let mut given = self.given.lock().unwrap();
        if given.len() > 200 {
            // One that is locked is being opened now.
            given.retain(|_, s| s.try_lock().map_or(true, |g| g.as_ref().is_some_and(|g| g.at.elapsed() < KEPT)));
        }
        given.entry(key.to_string()).or_default().clone()
    }

    fn first_film(&self, addons: Vec<Addon>, key: &Key, largest: Option<u64>, here: bool, imdb: &dyn Fn() -> Option<String>,
        look: &dyn Fn(&Stream, Duration) -> Look) -> Result<Open, String> {
        let until = Instant::now() + FIND;
        // Its own add-on first. The others when that one is gone, or has nothing that plays.
        let (own, others): (Vec<Addon>, Vec<Addon>) = addons.into_iter().partition(|a| a.id == key.addon);
        let (mut tried, mut waiting, mut torrents, mut silent, mut shut) = (0, false, false, Vec::new(), None::<String>);
        // The file someone chose, or the best there was: its resolution.
        let (mut asked, mut top) = (None::<u8>, 0);
        let mut chosen = self.did(&key.text());
        for some in [own, others] {
            if some.is_empty() {
                continue;
            }
            let found = self.find_in(some, key.show, key.tmdb, key.at, true, imdb);
            silent.extend(found.silent);
            waiting |= found.streams.iter().flat_map(|(_, s)| s.iter()).any(|s| s.waiting);
            torrents |= found.streams.iter().flat_map(|(_, s)| s.iter()).any(|s| s.magnet.is_some());
            if asked.is_none() && key.exact() {
                asked = found.streams.iter().filter(|(a, _)| a.id == key.addon).flat_map(|(_, s)| s.iter()).find(|s| s.pick == key.pick).map(Stream::res)
                    .or_else(|| key.pick.split('.').next()?.parse().ok());
            }
            if let Some(best) = copies(&found.streams, key, largest, |_| None).first() {
                top = top.max(best.stream.res());
            }
            // An add-on whose service shuts the account out has no other copy that will do.
            let mut out: Vec<&str> = Vec::new();
            for c in copies(&found.streams, key, largest, |k| self.did(k)) {
                if out.contains(&c.addon.id.as_str()) {
                    continue;
                }
                let left = until.saturating_duration_since(Instant::now());
                // Cut short, a look says nothing of the copy.
                if left < Duration::from_secs(3) {
                    return Err("The copies are slow to open. Try again in a moment.".into());
                }
                let Some(url) = &c.stream.url else { continue };
                tried += 1;
                let time = left.min(LOOK);
                match look(c.stream, time) {
                    Look::Film(to) => {
                        let exact = c.key == key.text();
                        let of = asked.map(|res| (res, chosen));
                        let note = if exact { None } else { say(of, top, c.stream.res()) };
                        return Ok(Open { url: if here { to } else { url.clone() }, headers: c.stream.headers.clone(), copy: c.key, note });
                    }
                    Look::Not(did) => {
                        eprintln!("api: add-on {}: a copy won't play: {}", c.addon.name, did.word());
                        if did == Did::Account {
                            out.push(&c.addon.id);
                            shut = Some(c.addon.name.clone());
                        }
                        if c.key == key.text() {
                            chosen = Some(did);
                        }
                        // One that was given less time than others isn't blamed for it.
                        if did != Did::Broken || time == LOOK {
                            self.note(&c.key, did);
                        }
                    }
                }
            }
        }
        Err(match shut {
            Some(name) => format!("{name} couldn’t get into its service. Check your account there."),
            None if tried > 0 => "None of the copies would play.".into(),
            None if waiting => "No copy is ready. Choose one in Sources to have its service fetch it.".into(),
            None if torrents => "This is only there as torrents, and none would start by itself. Choose one in Sources.".into(),
            None if !silent.is_empty() => format!("{} didn’t answer.", silent.join(" and ")),
            None => "Your add-ons have nothing for this that plays.".into(),
        })
    }

    /// Whether what they were last asked about is there as a torrent.
    pub(super) fn has_torrents(&self, core: &Core, key: &Key) -> bool {
        self.find(core, key.show, key.tmdb, key.at, false).streams.iter().any(|(_, s)| s.iter().any(|s| s.magnet.is_some()))
    }

    /// Which copy a key opened, for the player that has it on.
    pub(super) fn opened(&self, key: &str) -> Value {
        let slot = self.slot(key);
        let slot = slot.lock().unwrap();
        match slot.as_ref().map(|g| &g.open) {
            Some(Ok(o)) => json!({ "copy": o.copy, "note": o.note }),
            _ => json!({}),
        }
    }

    /// The copy a key opened won't do, for `why`. Whether opening it again may give another.
    fn next(&self, key: &str, why: &str) -> Value {
        let slot = self.slot(key);
        let mut slot = slot.lock().unwrap();
        let answer = match slot.as_ref() {
            // Nothing was given, or by a core that has started again since.
            None => json!({ "again": true }),
            Some(Given { open: Err(words), .. }) => json!({ "again": false, "error": words }),
            // The player's patience ran out while the copies were looked at: this one hasn't had its turn.
            Some(Given { open: Ok(_), at }) if why == "slow" && at.elapsed() < Duration::from_secs(15) => return json!({ "again": true }),
            Some(Given { open: Ok(o), .. }) => {
                self.note(&o.copy, match why {
                    "clip" => Did::Refused,
                    "user" | "unsupported" => Did::Passed,
                    _ => Did::Broken,
                });
                json!({ "again": true })
            }
        };
        // The add-ons' answers stay: the next copy is in them.
        *slot = None;
        answer
    }

    pub(super) fn status(&self, core: &Core) -> Value {
        json!({ "addons": list(core).iter().map(|a| json!({ "id": a.id, "name": a.name, "host": a.host() })).collect::<Vec<_>>(),
            "largestGb": core.link.synced(|s| s.settings.get(LARGEST).and_then(Value::as_u64)).unwrap_or(0) })
    }

    pub(super) fn action(&self, core: &Core, action: &str, body: Option<&[u8]>) -> (u16, Value) {
        let v = body.and_then(|b| serde_json::from_slice::<Value>(b).ok()).unwrap_or(Value::Null);
        let key = v["k"].as_str().filter(|k| Key::parse(k).is_some());
        match (action, key) {
            ("next", Some(k)) => return (200, self.next(k, v["why"].as_str().unwrap_or(""))),
            ("played", Some(k)) => {
                if let Some(copy) = self.opened(k)["copy"].as_str() {
                    self.note(copy, Did::Played);
                }
                return (200, json!({ "ok": true }));
            }
            _ => {}
        }
        if action == "limit" {
            let gb = v["gb"].as_u64().unwrap_or(0).min(1000);
            return match core.link.put_and_share("st", LARGEST, json!(gb), |r| core.lan.share(r)) {
                Ok(()) => (200, self.status(core)),
                Err(e) => (400, json!({ "error": e })),
            };
        }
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

/// The positions of one title's add-on copies and torrents, the newest of each episode (or the film's), with its key.
pub(super) fn positions_of(positions: &serde_json::Map<String, Value>, show: bool, tmdb: i64) -> HashMap<Option<(i64, i64)>, (Key, Value)> {
    let mut out: HashMap<Option<(i64, i64)>, (Key, Value)> = HashMap::new();
    for (key, p) in positions.iter().filter(|(k, _)| opens_for_play_only(k)) {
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
/// TMDB gives up to twenty seasons at once: what to ask for each of a show's lots of them.
fn season_asks(show: &Value) -> (Vec<i64>, Vec<String>) {
    let seasons: Vec<i64> = show["seasons"].as_array().into_iter().flatten().filter_map(|s| s["season_number"].as_i64()).filter(|n| *n > 0).collect();
    let asks = seasons.chunks(20).map(|some| format!("append_to_response={}", some.iter().map(|n| format!("season/{n}")).collect::<Vec<_>>().join(","))).collect();
    (seasons, asks)
}

/// Whether [`episodes`] has all it needs here, and won't wait for TMDB.
pub(super) fn episodes_here(core: &Core, tmdb: i64) -> bool {
    let path = format!("tv/{tmdb}");
    super::tmdb_here(core, true, tmdb, SHOW_QUERY)
        && super::tmdb(core, &path, SHOW_QUERY).is_none_or(|show| season_asks(&show).1.iter().all(|ask| super::tmdb_here(core, true, tmdb, ask)))
}

pub(super) fn episodes(core: &Core, tmdb: i64, positions: &serde_json::Map<String, Value>, follow: Option<&Key>, policy: SourcePolicy) -> Vec<Value> {
    let Some(show) = super::tmdb(core, &format!("tv/{tmdb}"), SHOW_QUERY) else { return vec![] };
    let (seasons, asks) = season_asks(&show);
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let jobs: Vec<_> = asks.iter().map(|ask| scope.spawn(move || super::tmdb(core, &format!("tv/{tmdb}"), ask))).collect();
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
            out.push(json!({ "season": s, "episode": n, "label": format!("S{s} E{n}"), "name": e["name"], "origin": key.origin(),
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
    let (label, provider) = if key.torrent() { ("Torrent", "Torrents") } else { ("Add-on", "Add-ons") };
    json!({ "label": label, "url": "", "mediaKey": key.text(), "quality": 0, "position": position, "name": "", "provider": provider,
        "origin": key.origin(), "ext": "", "added": 0, "version": "" })
}

#[cfg(test)]
#[path = "addons_tests.rs"]
mod tests;
