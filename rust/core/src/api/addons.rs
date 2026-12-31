//! Stremio add-ons: small web services the user pasted the address of. Their manifests say what they offer: streams
//! (they join a title's other copies in Sources), catalogs, pages and subtitles. Every request is built here.
//!
//!  - GET  /api/addons: the add-ons, by name and host. Never the address: it often holds the user's own keys.
//!  - POST /api/addons/add {"address"}: any form of it people copy (https://, stremio://, its /configure page).
//!  - POST /api/addons/remove {"id"}
//!
//! They are kept in the account's "stremioAddons" setting ([{manifestUrl, name, can}]), which the Android app and the
//! server's panel read and write too; `can` is ours (what the manifest said the add-on offers) and they may leave it out.
//! Credential-bearing add-ons imported for one profile are kept in "stremioAddons:<profile>" instead, read beside it.
//! Manifest and resource answers live in memory only: address queries can hold keys.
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
/// Credential-bearing add-ons imported for one profile live in their own setting: `<SETTING>:<profile>`.
fn private_key(profile: &str) -> String {
    format!("{SETTING}:{profile}")
}
/// How long an add-on's answer is used, and one with nothing in it.
const KEPT: Duration = Duration::from_secs(600);
const KEPT_EMPTY: Duration = Duration::from_secs(60);
/// How long one that didn't answer is left alone.
const LEFT_ALONE: Duration = Duration::from_secs(20);
/// How long a manifest or catalog answer may take: a page is waiting for it.
const QUICK: Duration = Duration::from_secs(4);
/// How long a quick lookup may wait for a free worker before it is given up unsent. That is no failure of the add-on.
const QUEUED: Duration = Duration::from_secs(5);
/// How long all of one title's stream lookups may take together, queue included.
const STREAM_WAIT: Duration = Duration::from_secs(12);
/// How many manifest and resource answers are kept before old ones are swept.
const CACHED: usize = 400;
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
/// Bounds on one stream answer: entries read, streams kept, and the length of any display field.
const MOST_STREAMS: usize = 500;
const MOST_SCANNED: usize = 2000;
const FIELD: usize = 512;
const ABOUT_FIELD: usize = 2048;
const URL_FIELD: usize = 8192;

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
    /// What its manifest said it can do, kept with the add-on in the account's list. None: not read yet, which counts as
    /// "has streams, the rest unknown".
    can: Option<Can>,
}

/// What an add-on can do, learnt from its manifest once and kept: a manifest that is slow or down later changes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Can {
    pub movie_streams: bool,
    pub series_streams: bool,
    pub subtitles: bool,
    pub catalog: bool,
    pub meta: bool,
}

impl Can {
    fn of(m: &Manifest) -> Can {
        let has = |name: &str| m.resources.iter().any(|r| r.name() == name);
        Can { movie_streams: declares_stream(m, false), series_streams: declares_stream(m, true), subtitles: has("subtitles"), catalog: has("catalog"), meta: has("meta") }
    }
    fn streams(self, show: bool) -> bool {
        if show { self.series_streams } else { self.movie_streams }
    }
    /// How it is written in the account's setting: the words of what it can do.
    fn words(self) -> Vec<&'static str> {
        [("movie-streams", self.movie_streams), ("series-streams", self.series_streams), ("subtitles", self.subtitles), ("catalog", self.catalog), ("meta", self.meta)]
            .into_iter().filter_map(|(w, on)| on.then_some(w)).collect()
    }
    /// None for anything that isn't a list of words, as an add-on saved before this was kept.
    fn read(setting: &Value) -> Option<Can> {
        let words = setting.as_array()?;
        let has = |w: &str| words.iter().any(|x| x.as_str() == Some(w));
        Some(Can { movie_streams: has("movie-streams"), series_streams: has("series-streams"), subtitles: has("subtitles"), catalog: has("catalog"), meta: has("meta") })
    }
}

/// One entry of a manifest's `resources`: just its name, or its name with the types and id prefixes it takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ManifestResource {
    Short(String),
    Full { name: String, types: Vec<String>, prefixes: Vec<String> },
}

impl ManifestResource {
    pub(super) fn name(&self) -> &str {
        match self {
            ManifestResource::Short(name) | ManifestResource::Full { name, .. } => name,
        }
    }
}

/// One catalog a manifest offers.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Catalog {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub extra: Vec<Value>,
}

/// What an add-on's manifest says it offers. Malformed entries are left out; a manifest with nothing usable is refused.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Manifest {
    pub name: String,
    pub resources: Vec<ManifestResource>,
    pub catalogs: Vec<Catalog>,
    pub types: Vec<String>,
    pub prefixes: Vec<String>,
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
    /// The add-on origin this stream came from, for the outbound destination policy.
    source: String,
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

/// Words of an address that are no key: what any add-on address holds, and what a path says about itself.
const PLAIN: [&str; 16] = ["manifest.json", "manifest", "configure", "stremio", "addon", "addons", "config", "catalog", "stream", "streams", "subtitles", "subtitle", "movie",
    "series", "public", "stable"];

/// The parts of an address that can hold a key, each 6 letters or more, in lower case and with its percent-codes undone:
/// every path segment and the value after its `=`, every query value, the user info and its parts. Not the host's own
/// words nor plain ones.
fn key_parts(manifest: &str) -> Vec<String> {
    let rest = manifest.split_once("://").map_or(manifest, |(_, r)| r);
    let (before, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, path) = before.split_once('/').unwrap_or((before, ""));
    let (info, host) = authority.rsplit_once('@').unwrap_or(("", authority));
    let host = host.to_lowercase();
    let own: Vec<&str> = host.split(['.', ':']).collect();
    let mut out: Vec<String> = Vec::new();
    let mut add = |part: &str| {
        for text in [part.to_string(), crate::decode(part)] {
            let text = text.to_lowercase();
            if text.chars().count() >= 6 && !PLAIN.contains(&text.as_str()) && !own.contains(&text.as_str()) && !out.contains(&text) {
                out.push(text);
            }
        }
    };
    add(path);
    for segment in path.split(['/', '|']) {
        add(segment);
        if let Some((_, value)) = segment.split_once('=') {
            add(value);
        }
    }
    add(query);
    for pair in query.split('&') {
        add(pair.split_once('=').map_or(pair, |(_, v)| v));
    }
    if !info.is_empty() {
        add(info);
        info.split(':').for_each(&mut add);
    }
    out
}

/// Whether an add-on address is configured with a key or login: any query, user info or path word that isn't plain.
/// Plain public addresses (`https://host/manifest.json`) are safe to share between profiles; the rest are credentials.
pub(super) fn carries_secret(manifest: &str) -> bool {
    let rest = manifest.trim().split_once("://").map_or(manifest.trim(), |(_, r)| r);
    let (before, query) = rest.split_once('?').unwrap_or((rest, ""));
    if !query.is_empty() { return true; }
    let (authority, path) = before.split_once('/').unwrap_or((before, ""));
    if authority.contains('@') { return true; }
    path.split('/').any(|segment| {
        let segment = segment.to_lowercase();
        !segment.is_empty() && !PLAIN.contains(&segment.as_str())
    })
}

/// Whether `name` repeats the add-on's address, or any part of it that can hold a key.
fn echoes_address(name: &str, manifest: &str) -> bool {
    let (name, manifest) = (name.to_lowercase(), manifest.to_lowercase());
    let bare = manifest.split_once("://").map_or(manifest.as_str(), |(_, r)| r);
    let endpoint = bare.split_once('?').map_or(bare, |(b, _)| b);
    let base = endpoint.trim_end_matches("/manifest.json");
    name.contains(bare) || (!base.is_empty() && name.contains(base)) || key_parts(&manifest).iter().any(|part| name.contains(part.as_str()))
}

/// A manifest's own name, unless it repeats the address or a key in it.
pub(super) fn safe_name(name: &str, manifest: &str) -> String {
    let name = name.trim();
    if name.is_empty() || echoes_address(name, manifest) {
        "Add-on".into()
    } else {
        name.to_string()
    }
}

#[cfg(test)]
thread_local! {
    static CLEANSE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn cleanse_builds(reset: bool) -> usize {
    CLEANSE_BUILDS.with(|c| {
        let n = c.get();
        if reset { c.set(0); }
        n
    })
}

/// One manifest address's words, worked out once for every display field of one answer: its bare and base forms for
/// spotting an echo, and its key-bearing pieces as needles, longest first.
pub(super) struct Cleanse {
    empty: bool,
    bare: String,
    base: String,
    keys: Vec<String>,
    needles: Vec<String>,
}

impl Cleanse {
    pub(super) fn of(manifest: &str) -> Cleanse {
        #[cfg(test)]
        CLEANSE_BUILDS.with(|c| c.set(c.get() + 1));
        let lower = manifest.to_lowercase();
        let bare = lower.split_once("://").map_or(lower.as_str(), |(_, r)| r).to_string();
        let base = bare.split_once('?').map_or(bare.as_str(), |(b, _)| b).trim_end_matches("/manifest.json").to_string();
        let keys = key_parts(&lower);
        let mut needles = keys.clone();
        for extra in [bare.as_str(), base.as_str()] {
            if extra.len() >= 6 && !needles.iter().any(|p| p == extra) {
                needles.push(extra.to_string());
            }
        }
        needles.sort_by_key(|p| std::cmp::Reverse(p.len()));
        Cleanse { empty: manifest.is_empty(), bare, base, keys, needles }
    }

    fn echoes(&self, name_lower: &str) -> bool {
        name_lower.contains(&self.bare) || (!self.base.is_empty() && name_lower.contains(&self.base))
            || self.keys.iter().any(|part| name_lower.contains(part.as_str()))
    }

    /// A display word from this add-on with every key-bearing piece of its address taken out; `fallback` when nothing is left.
    pub(super) fn clean(&self, text: &str, fallback: &str) -> String {
        let text = text.trim();
        if text.is_empty() {
            return fallback.to_string();
        }
        if self.empty {
            return text.to_string();
        }
        let lower = text.to_lowercase();
        if !self.echoes(&lower) {
            return text.to_string();
        }
        if !text.is_ascii() {
            return fallback.to_string();
        }
        let mut out = String::new();
        let mut i = 0;
        while i < text.len() {
            if let Some(n) = self.needles.iter().find(|n| lower[i..].starts_with(n.as_str())) {
                out.push('…');
                i += n.len();
            } else {
                let ch = text[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        let cleaned = out.trim().to_string();
        if cleaned.is_empty() { fallback.to_string() } else { cleaned }
    }
}

/// A URL with an HTTP(S) scheme, a host, no embedded login, whitespace or control bytes.
fn web_url(url: &str) -> bool {
    let url = url.trim();
    if url.len() < 8 || url.len() > URL_FIELD || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return false;
    }
    if url.split_once("://").is_some_and(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or("").contains('@')) {
        return false;
    }
    let Ok(req) = ureq::get(url).request_url() else { return false };
    let parsed = req.as_url();
    matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty() && parsed.password().is_none()
}

/// A URL's web origin, lower-cased: scheme://host:port.
fn origin_of(url: &str) -> Option<String> {
    let req = ureq::get(url.trim()).request_url().ok()?;
    let parsed = req.as_url();
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?.trim_matches(['[', ']']).to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some(format!("{scheme}://{host}:{port}"))
}

/// A URL's authority as (host, port), for steering requests and recognising core's own address.
pub(crate) fn authority_of(url: &str) -> Option<(String, u16)> {
    let req = ureq::get(url.trim()).request_url().ok()?;
    let parsed = req.as_url();
    let host = parsed.host_str()?.trim_matches(['[', ']']).to_ascii_lowercase();
    Some((host, parsed.port_or_known_default()?))
}

fn host_of(url: &str) -> Option<String> {
    authority_of(url).map(|(host, _)| host)
}

/// Ports this core listens on itself: the add-on's own local host may use any other port, never these.
fn core_ports() -> &'static Mutex<Vec<u16>> {
    static PORTS: std::sync::OnceLock<Mutex<Vec<u16>>> = std::sync::OnceLock::new();
    PORTS.get_or_init(|| Mutex::new(Vec::new()))
}

pub(crate) fn hold_core_port(port: u16) {
    if port == 0 { return; }
    let mut ports = core_ports().lock().unwrap_or_else(|e| e.into_inner());
    if !ports.contains(&port) { ports.push(port); }
}

#[cfg(test)]
pub(crate) fn release_core_port(port: u16) {
    core_ports().lock().unwrap_or_else(|e| e.into_inner()).retain(|p| *p != port);
}

fn is_core_port(port: u16) -> bool {
    core_ports().lock().unwrap_or_else(|e| e.into_inner()).contains(&port)
}

/// Whether a URL points at this core's own listening port on a local host.
pub(crate) fn is_core_address(url: &str) -> bool {
    let Some((host, port)) = authority_of(url) else { return false };
    is_core_port(port) && (host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| !public_address(ip)))
}

fn netloc_host_port(netloc: &str) -> Option<(&str, u16)> {
    let (host, port) = netloc.rsplit_once(':')?;
    Some((host.trim_matches(['[', ']']), port.parse::<u16>().ok()?))
}

/// Addresses of this machine's own interfaces, found without sending anything, so core's own public address is refused.
fn local_addresses() -> &'static Vec<std::net::IpAddr> {
    static IPS: std::sync::OnceLock<Vec<std::net::IpAddr>> = std::sync::OnceLock::new();
    IPS.get_or_init(|| {
        let mut out = Vec::new();
        for (bind, target) in [("0.0.0.0:0", "192.0.2.1:9"), ("[::]:0", "[2001:db8::1]:9")] {
            if let Ok(sock) = std::net::UdpSocket::bind(bind) {
                if sock.connect(target).is_ok() {
                    if let Ok(addr) = sock.local_addr() {
                        if !out.contains(&addr.ip()) {
                            out.push(addr.ip());
                        }
                    }
                }
            }
        }
        out
    })
}

/// Whether an address is outside local, private, link-local, shared, reserved and core-owned ranges.
fn public_address(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    if local_addresses().contains(&ip) {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified() || v4.is_broadcast() || v4.is_multicast()
                || o[0] == 0 || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2))
                || (o[0] == 198 && (o[1] == 51 && o[2] == 100 || (18..=19).contains(&o[1])))
                || (o[0] == 203 && o[1] == 0 && o[2] == 113)
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_address(IpAddr::V4(v4));
            }
            let s = v6.segments();
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xffc0) == 0xfec0
                || (s[0] == 0x2001 && s[1] == 0x0db8) || (s[0] == 0x64 && s[1] == 0xff9b && s[2] == 0 && s[3] == 0))
        }
    }
}

/// An agent whose resolver refuses local, private, link-local and core-owned connection addresses, except the
/// add-on's own local host (on any port but core's own). Checking here covers the address actually connected to.
pub(crate) fn gated(builder: ureq::AgentBuilder, allow: Option<String>) -> ureq::Agent {
    gated_with(builder, allow, false)
}

/// The same gate, with core's own port allowed too for the one initial address core handed the library.
pub(crate) fn gated_with(builder: ureq::AgentBuilder, allow: Option<String>, through_core: bool) -> ureq::Agent {
    builder.resolver(move |netloc: &str| -> std::io::Result<Vec<std::net::SocketAddr>> {
        use std::net::ToSocketAddrs;
        let addrs: Vec<std::net::SocketAddr> = netloc.to_socket_addrs()?.collect();
        if addrs.is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no address"));
        }
        let own = netloc_host_port(netloc).is_some_and(|(host, port)| {
            allow.as_deref().is_some_and(|h| host.eq_ignore_ascii_case(h)) && (through_core || !is_core_port(port))
        });
        if !own && addrs.iter().any(|a| !public_address(a.ip())) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "destination is not public"));
        }
        Ok(addrs)
    }).build()
}

#[cfg(test)]
thread_local! {
    static AGENT_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn agent_builds(reset: bool) -> usize {
    AGENT_BUILDS.with(|c| {
        let n = c.get();
        if reset { c.set(0); }
        n
    })
}

/// One gated agent per policy and timeout shape, so probes and proxied range requests reuse connections and TLS
/// sessions instead of building a fresh agent and handshake for each one. The resolver still checks every connection.
fn cached_gated(kind: u8, allow: Option<String>, builder: impl FnOnce() -> ureq::AgentBuilder) -> Arc<ureq::Agent> {
    static AGENTS: std::sync::OnceLock<Mutex<HashMap<(u8, Option<String>), Arc<ureq::Agent>>>> = std::sync::OnceLock::new();
    let mut all = AGENTS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner());
    if all.len() > 64 {
        all.clear();
    }
    all.entry((kind, allow.clone())).or_insert_with(|| {
        #[cfg(test)]
        AGENT_BUILDS.with(|c| c.set(c.get() + 1));
        Arc::new(gated(builder(), allow))
    }).clone()
}

/// Whether a host names this machine or its local network, so a local add-on may keep talking to its own origin.
fn local_host(url: &str) -> bool {
    let Some(host) = host_of(url) else { return false };
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return !public_address(ip);
    }
    !host.contains('.') || host == "localhost"
        || [".localhost", ".local", ".lan", ".home", ".internal", ".home.arpa", ".localdomain", ".ts.net"].iter().any(|s| host.ends_with(s))
}

/// The add-on's own local host when its configured address is on a local host; a public address gets no local pass.
pub(crate) fn local_authority(url: &str) -> Option<String> {
    if local_host(url) { host_of(url) } else { None }
}

/// A request header that carries a credential or login and must stay on its original origin.
fn sensitive_header(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(n.as_str(), "authorization" | "proxy-authorization" | "cookie" | "set-cookie")
        || n.contains("auth") || n.contains("token") || n.contains("key") || n.contains("secret")
}

/// Headers for `url`, keeping sensitive ones only while it is still on `original`'s origin.
fn headers_for(url: &str, original: &str, headers: &[(String, String)]) -> Vec<(String, String)> {
    let same = origin_of(url).is_some() && origin_of(url) == origin_of(original);
    headers.iter().filter(|(k, _)| same || !sensitive_header(k)).cloned().collect()
}

impl Addon {
    fn new(manifest: &str, name: &str) -> Option<Addon> {
        let (base, query) = manifest.split_once("/manifest.json")?;
        Some(Addon { id: short(manifest), name: safe_name(name, manifest), base: base.into(), query: query.into(), manifest: manifest.into(), can: None })
    }
    fn host(&self) -> &str {
        self.base.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("").rsplit('@').next().unwrap_or("")
    }
    /// The add-on's own local host when local, and configured manifest address, for destination and key checks.
    pub(super) fn origin(&self) -> Option<String> {
        local_authority(&self.manifest)
    }
    pub(super) fn manifest_url(&self) -> &str {
        &self.manifest
    }
}

fn shared_list(core: &Core) -> Vec<Addon> {
    core.link.synced(|s| s.settings.get(SETTING).map(read_list).unwrap_or_default())
}

fn private_list(core: &Core, profile: &str) -> Vec<Addon> {
    let key = private_key(profile);
    core.link.synced(|s| s.settings.get(&key).map(read_list).unwrap_or_default())
}

/// The add-ons usable on this device now: the account's shared list and the active profile's private ones.
fn list(core: &Core) -> Vec<Addon> {
    let mut all = shared_list(core);
    for addon in private_list(core, &core.link.profile()) {
        if !all.iter().any(|a| a.id == addon.id) {
            all.push(addon);
        }
    }
    all
}

fn put_list(core: &Core, key: &str, addons: &[Addon]) -> Result<(), String> {
    core.link.put_and_share("st", key, setting_rows(addons), |r| core.lan.share(r))
}

fn profile_here(core: &Core, profile: &str) -> bool {
    profile == "main" || core.link.shared("pr", profile).is_some()
}

/// Those, and core's own with the films that are free to watch.
fn every(core: &Core, show: bool, tmdb: i64) -> Vec<Addon> {
    let mut all = list(core);
    if !show && crate::free::film(tmdb).is_some() && core.link.synced(crate::free::on) {
        all.push(Addon { id: crate::free::ADDON.into(), name: "Free to watch".into(), base: String::new(), query: String::new(), manifest: String::new(), can: None });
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
        Addon::new(&manifest, a["name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or("Add-on")).map(|addon| Addon { can: Can::read(&a["can"]), ..addon })
    }).collect()
}

/// The account setting's shape, which the Android app and the server's panel read and write too. `can` is ours: they
/// leave it out when they write the list, and it is read again from the add-on's manifest.
fn setting_rows(addons: &[Addon]) -> Value {
    json!(addons.iter().map(|a| {
        let mut row = json!({ "manifestUrl": a.manifest, "name": a.name });
        if let Some(can) = a.can {
            row["can"] = json!(can.words());
        }
        row
    }).collect::<Vec<_>>())
}

/// How many quick lookups may run at once, so a slow name or connection can't hold a page or spawn a thread per add-on.
const WORKERS: usize = 4;
/// How many stream lookups may run at once, shared by every caller and kept apart from the quick workers.
const STREAM_WORKERS: usize = 4;
/// How many batch lookups (every add-on's manifest, catalog or meta) may run at once on their shared pool.
const FANOUT_WORKERS: usize = 12;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// A pool of fixed workers taking jobs from one queue. DNS and connects block their thread, so callers time each job.
fn pool(name: &'static str, count: usize) -> Mutex<std::sync::mpsc::Sender<Job>> {
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    let rx = Arc::new(Mutex::new(rx));
    for _ in 0..count {
        let rx = rx.clone();
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || loop {
            let job = { rx.lock().unwrap().recv() };
            let Ok(job) = job else { break };
            job();
        });
    }
    Mutex::new(tx)
}

/// A pool for quick lookups: manifests, catalogs and subtitles.
fn workers() -> &'static Mutex<std::sync::mpsc::Sender<Job>> {
    static POOL: std::sync::OnceLock<Mutex<std::sync::mpsc::Sender<Job>>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| pool("addon-quick", WORKERS))
}

/// A pool for stream lookups: slow enough that they must not hold a quick lookup or spawn threads per add-on.
fn stream_workers() -> &'static Mutex<std::sync::mpsc::Sender<Job>> {
    static POOL: std::sync::OnceLock<Mutex<std::sync::mpsc::Sender<Job>>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| pool("addon-stream", STREAM_WORKERS))
}

/// A shared bounded pool for a page's batch lookups, so asking every add-on costs no thread per add-on and no new
/// thread on a cache hit.
fn fan_workers() -> &'static Mutex<std::sync::mpsc::Sender<Job>> {
    static POOL: std::sync::OnceLock<Mutex<std::sync::mpsc::Sender<Job>>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| pool("addon-fanout", FANOUT_WORKERS))
}

/// How a bounded job ended.
enum Bounded<T> {
    Done(T),
    /// It started and didn't finish in its time.
    Late,
    /// No worker was free in time: it never started, so it says nothing of what it was to ask.
    Unsent,
}

/// Runs `job` on a bounded worker. It waits for a free worker until `queue`, and once the job has started for `run`: its
/// deadline, which the job is given, starts then and not before. What is still blocked afterwards is left behind, and a job
/// given up before it started is never run.
fn bounded<T: Send + 'static>(queue: Instant, run: Duration, job: impl FnOnce(Instant) -> T + Send + 'static) -> Bounded<T> {
    enum Msg<T> {
        Began,
        Done(T),
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let given_up = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let off = given_up.clone();
    let sent = workers().lock().unwrap().send(Box::new(move || {
        if off.load(Ordering::Relaxed) {
            return;
        }
        let _ = tx.send(Msg::Began);
        let _ = tx.send(Msg::Done(job(Instant::now() + run)));
    })).is_ok();
    if !sent || !matches!(rx.recv_timeout(queue.saturating_duration_since(Instant::now())), Ok(Msg::Began)) {
        given_up.store(true, Ordering::Relaxed);
        return Bounded::Unsent;
    }
    match rx.recv_timeout(run) {
        Ok(Msg::Done(got)) => Bounded::Done(got),
        _ => Bounded::Late,
    }
}

/// One quick lookup inside the time left: a redirect gets only what remains, and a 404 stays distinct from a bad 200.
/// The configured add-on's own authority is the only local destination allowed, at the start and after each redirect.
fn quick_answer(start: &str, deadline: Instant) -> Result<Option<Value>, String> {
    let mut at = start.to_string();
    let allow = local_authority(start);
    for _ in 0..6 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("it didn’t answer".into());
        }
        if !web_url(&at) {
            return Err("it didn’t answer".into());
        }
        let agent = gated(ureq::AgentBuilder::new().redirects(0).timeout_connect(left).user_agent("jaskTV"), allow.clone());
        let answer = match agent.get(&at).timeout(left).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(ureq::Error::Status(code, _)) => return Err(format!("it answered with error {code}")),
            Err(_) => return Err("it didn’t answer".into()),
        };
        if (300..400).contains(&answer.status()) {
            let Some(to) = answer.header("Location").and_then(|l| redirect(&at, l.trim())).filter(|to| web_url(to)) else {
                return Err("it didn’t answer".into());
            };
            at = to;
            continue;
        }
        use std::io::Read;
        let mut body = Vec::new();
        answer.into_reader().take(8 << 20).read_to_end(&mut body).map_err(|_| "its answer stopped halfway".to_string())?;
        if Instant::now() >= deadline {
            return Err("it didn’t answer".into());
        }
        let v = serde_json::from_slice(&body).map_err(|_| "its answer isn’t an add-on’s".to_string())?;
        return Ok(Some(v));
    }
    Err("it didn’t answer".into())
}

/// A manifest or catalog answer, with the short time a page can wait for it, counted from when its request starts. None:
/// no worker was free, so it wasn't asked.
fn ask_quick(url: &str, wait: Duration, queued: Duration) -> Option<Result<Option<Value>, String>> {
    let url = url.to_string();
    let queue = Instant::now() + queued;
    match bounded(queue, wait, move |deadline| quick_answer(&url, deadline)) {
        Bounded::Done(got) => Some(got),
        Bounded::Late => Some(Err("it didn’t answer".into())),
        Bounded::Unsent => None,
    }
}

/// A stream answer read inside the time left; a 404 is an empty list, as before.
fn stream_answer(url: &str, deadline: Instant, manifest: &str) -> Result<Arc<Vec<Stream>>, String> {
    match quick_answer(url, deadline) {
        Ok(Some(v)) => {
            let mut streams = read_streams_for(&v, manifest, Some(deadline));
            let source = origin_of(url).unwrap_or_default();
            for s in &mut streams { s.source = source.clone(); }
            Ok(Arc::new(streams))
        }
        Ok(None) => Ok(Arc::new(Vec::new())),
        Err(why) => Err(why),
    }
}

/// The strings of one array field, trimmed and without the empty ones.
fn texts(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)).collect()
}

fn read_resources(manifest: &Value) -> Vec<ManifestResource> {
    manifest["resources"].as_array().into_iter().flatten().filter_map(|r| {
        if let Some(name) = r.as_str().map(str::trim).filter(|n| !n.is_empty()) {
            return Some(ManifestResource::Short(name.to_string()));
        }
        let name = r["name"].as_str().map(str::trim).filter(|n| !n.is_empty())?;
        Some(ManifestResource::Full { name: name.to_string(), types: texts(&r["types"]), prefixes: texts(&r["idPrefixes"]) })
    }).collect()
}

/// Whether it offers anything zedTV uses: catalogs, pages, subtitles or streams.
fn useful(r: &ManifestResource) -> bool {
    matches!(r.name(), "catalog" | "meta" | "stream" | "subtitles")
}

/// Whether a manifest declares stream support for a film or a series.
fn declares_stream(m: &Manifest, show: bool) -> bool {
    let kind = if show { "series" } else { "movie" };
    m.resources.iter().any(|r| match r {
        ManifestResource::Short(name) => name == "stream",
        ManifestResource::Full { name, types, .. } => name == "stream" && (types.is_empty() || types.iter().any(|t| t == kind)),
    })
}

/// A manifest as structured data. Malformed manifests are refused with a fixed sentence that never holds the address or name.
fn parse_manifest(manifest: &Value) -> Result<Manifest, String> {
    let name = manifest["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
    let id = manifest["id"].as_str().map(str::trim).filter(|i| !i.is_empty());
    let (Some(name), Some(_)) = (name, id) else {
        return Err("There’s no Stremio add-on at that address.".into());
    };
    let resources = read_resources(manifest);
    if !resources.iter().any(useful) {
        return Err("This add-on has no lists, pages, subtitles or streams, so there’s nothing in it to use.".into());
    }
    let catalogs = manifest["catalogs"].as_array().into_iter().flatten().filter_map(|c| {
        let kind = c["type"].as_str()?.trim();
        let id = c["id"].as_str()?.trim();
        if kind.is_empty() || id.is_empty() {
            return None;
        }
        let name = c["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).unwrap_or(id).to_string();
        Some(Catalog { kind: kind.to_string(), id: id.to_string(), name, extra: c["extra"].as_array().cloned().unwrap_or_default() })
    }).collect();
    Ok(Manifest {
        name: name.to_string(),
        resources,
        catalogs,
        types: texts(&manifest["types"]),
        prefixes: texts(&manifest["idPrefixes"]),
    })
}

/// Where a resource of one type and id is asked for, with its extra arguments as the path segment Stremio uses.
pub(super) fn resource_url(a: &Addon, res: &str, kind: &str, id: &str, extra: &[(&str, &str)]) -> String {
    // Stream requests keep their old form; every other resource encodes each path part, so an ID can't move the endpoint.
    if res == "stream" {
        return format!("{}/stream/{kind}/{id}.json{}", a.base, a.query);
    }
    let enc = crate::search::enc;
    let mut url = format!("{}/{}/{}/{}", a.base, enc(res), enc(kind), enc(id));
    if !extra.is_empty() {
        let args: Vec<String> = extra.iter().map(|(k, v)| format!("{}={}", crate::search::enc(k), crate::search::enc(v))).collect();
        url.push('/');
        url.push_str(&args.join("&"));
    }
    url.push_str(".json");
    url.push_str(&a.query);
    url
}

/// How long one cached answer may stand: a 404 is empty and short, a failure shorter, a good answer ten minutes.
fn lasts(got: &Result<Value, String>) -> Duration {
    match got {
        Ok(v) if v.is_null() => KEPT_EMPTY,
        Ok(_) => KEPT,
        Err(_) => LEFT_ALONE,
    }
}

/// Which answer isn't shaped like a resource of `res`.
fn valid_resource(res: &str, v: &Value) -> Result<(), String> {
    let bad = || "its answer isn’t an add-on’s".to_string();
    if !v.is_object() {
        return Err(bad());
    }
    let ok = match res {
        "catalog" => v["metas"].is_array(),
        "meta" => v.get("meta").is_some_and(|m| m.is_object() || m.is_null()),
        "subtitles" => v["subtitles"].is_array(),
        "stream" => v["streams"].is_array(),
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(bad())
    }
}

/// One cache entry per URL being fetched: two pages asking at once share the answer.
type Flights = Mutex<HashMap<String, std::sync::Weak<Mutex<()>>>>;

fn flight(flights: &Flights, url: &str) -> Arc<Mutex<()>> {
    let mut all = flights.lock().unwrap();
    if let Some(slot) = all.get(url).and_then(std::sync::Weak::upgrade) {
        return slot;
    }
    if all.len() > CACHED {
        all.retain(|_, w| w.strong_count() > 0);
    }
    let slot = Arc::new(Mutex::new(()));
    all.insert(url.to_string(), Arc::downgrade(&slot));
    slot
}

/// What is said of a lookup that wasn't sent: it is not kept, so the next one asks.
const BUSY: &str = "too many lookups were waiting";

/// One cached answer, asked for again only when its time is up. A 404 is empty, not a failure; the cache is in RAM. `fetch`
/// gives None when nothing was asked: that is not the add-on's failure and isn't kept.
fn cached(cache: &Mutex<HashMap<String, (Instant, Result<Value, String>)>>, flights: &Flights, url: &str,
    fetch: impl FnOnce() -> Option<Result<Value, String>>) -> Result<Value, String> {
    let slot = flight(flights, url);
    let _one = slot.lock().unwrap();
    {
        let mut all = cache.lock().unwrap();
        if let Some((at, got)) = all.get(url) {
            if at.elapsed() < lasts(got) {
                return got.clone();
            }
            all.remove(url);
        }
        if all.len() > CACHED {
            all.retain(|_, (at, got)| at.elapsed() < lasts(got));
            if all.len() > CACHED {
                let mut times: Vec<Instant> = all.values().map(|(at, _)| *at).collect();
                times.sort_unstable();
                let oldest = times[times.len() - CACHED * 3 / 4];
                all.retain(|_, (at, _)| *at >= oldest);
            }
        }
    }
    let Some(got) = fetch() else { return Err(BUSY.into()) };
    cache.lock().unwrap().insert(url.to_string(), (Instant::now(), got.clone()));
    got
}

/// A fresh cached answer, checked without taking a worker; an expired entry is dropped so it is asked again.
pub(super) fn peek_cache(cache: &Mutex<HashMap<String, (Instant, Result<Value, String>)>>, url: &str) -> Option<Result<Value, String>> {
    let mut all = cache.lock().unwrap();
    let (at, got) = all.get(url)?;
    if at.elapsed() < lasts(got) {
        return Some(got.clone());
    }
    all.remove(url);
    None
}

/// A manifest's answer: from the cache, or one request. With `deadline` the request runs here on the caller's batch
/// worker under that one deadline instead of taking a quick worker of its own.
fn manifest_value(manifests: &Mutex<HashMap<String, (Instant, Result<Value, String>)>>, flights: &Flights, url: &str,
    wait: Duration, queued: Duration, deadline: Option<Instant>) -> Result<Value, String> {
    cached(manifests, flights, url, || {
        if deadline.is_some_and(|at| Instant::now() >= at) {
            return None;
        }
        let asked = match deadline {
            Some(at) => Some(quick_answer(url, at)),
            None => ask_quick(url, wait, queued),
        };
        asked.map(|got| got.and_then(|answer| match answer {
            None => Ok(Value::Null),
            Some(v) => parse_manifest(&v).map(|_| v),
        }))
    })
}

/// One resource's answer the same way.
fn resource_value(cache: &Mutex<HashMap<String, (Instant, Result<Value, String>)>>, flights: &Flights, url: &str,
    wait: Duration, queued: Duration, res: &str, deadline: Option<Instant>) -> Result<Value, String> {
    cached(cache, flights, url, || {
        if deadline.is_some_and(|at| Instant::now() >= at) {
            return None;
        }
        let asked = match deadline {
            Some(at) => Some(quick_answer(url, at)),
            None => ask_quick(url, wait, queued),
        };
        asked.map(|got| got.and_then(|answer| match answer {
            None => Ok(Value::Null),
            Some(v) => valid_resource(res, &v).map(|_| v),
        }))
    })
}

/// Runs `n` jobs over `items` with at most `WORKERS` threads, keeping the order of `items`.
pub(super) fn each_in_parallel<T: Sync, R: Send>(items: &[T], job: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.is_empty() {
        return Vec::new();
    }
    if let [item] = items {
        return vec![job(item)];
    }
    let slots: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = items.len().min(WORKERS.max(1));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                let got = job(item);
                *slots[i].lock().unwrap() = Some(got);
            });
        }
    });
    slots.into_iter().map(|s| s.into_inner().unwrap().expect("each item was run")).collect()
}

/// Sends one batch job to the shared fan-out pool; if the pool is gone, runs it inline rather than lose it.
fn launch_fan(work: Job) {
    if let Err(returned) = fan_workers().lock().unwrap().send(work) {
        let job = returned.0;
        job();
    }
}

/// Runs `job` for each item on the shared bounded fan-out pool, handing each answer to `each` as it arrives. Stops as
/// soon as `each` says so, skipping work that has not started, and never starts a thread per item or a second one per
/// request.
pub(super) fn all_in_parallel_early<T, R, F>(
    items: &[T],
    job: F,
    mut each: impl FnMut(usize, R) -> bool,
) where T: Clone + Send + Sync + 'static, R: Send + 'static, F: Fn(&T) -> R + Send + Sync + 'static {
    if items.is_empty() {
        return;
    }
    let items = Arc::new(items.to_vec());
    let job: Arc<F> = Arc::new(job);
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<(usize, R)>();
    for i in 0..items.len() {
        let (items, job, tx, stop) = (items.clone(), job.clone(), tx.clone(), stop.clone());
        let work: Job = Box::new(move || {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let run: &F = &*job;
            let got = run(&items[i]);
            let _ = tx.send((i, got));
        });
        launch_fan(work);
    }
    drop(tx);
    loop {
        match rx.recv() {
            Ok((i, got)) => {
                if !each(i, got) {
                    stop.store(true, Ordering::Relaxed);
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

/// Runs every job on the shared bounded fan-out pool, keeping the order of `items`. One item runs inline, so a single
/// add-on does not wake the pool; two or more are all sent together so one slow add-on never holds the others back.
pub(super) fn all_in_parallel<T, R>(items: &[T], job: impl Fn(&T) -> R + Send + Sync + 'static) -> Vec<R>
where T: Clone + Send + Sync + 'static, R: Send + 'static {
    if items.is_empty() {
        return Vec::new();
    }
    if let [item] = items {
        return vec![job(item)];
    }
    let mut slots: Vec<Option<R>> = items.iter().map(|_| None).collect();
    all_in_parallel_early(items, job, |i, got| {
        slots[i] = Some(got);
        true
    });
    slots.into_iter().map(|s| s.expect("each item was run")).collect()
}

/// What an add-on's answer has that can be played, each with a pick of its own.
fn read_streams(answer: &Value) -> Vec<Stream> {
    read_streams_for(answer, "", None)
}

/// Reads one stream answer under a cap on entries and field lengths, cancels at `until`, and keeps manifest keys out of
/// every display field. Duplicate picks are counted in a map, so a large answer stays linear.
fn read_streams_for(answer: &Value, manifest: &str, until: Option<Instant>) -> Vec<Stream> {
    let mut out: Vec<Stream> = Vec::new();
    let mut picks: HashMap<String, usize> = HashMap::new();
    let mut scanned = 0;
    let cleanse = Cleanse::of(manifest);
    let clipped = |v: &Value, most: usize| -> String {
        let Some(text) = v.as_str() else { return String::new() };
        text.trim().chars().take(most).collect()
    };
    for s in answer["streams"].as_array().into_iter().flatten() {
        if out.len() >= MOST_STREAMS || scanned >= MOST_SCANNED {
            break;
        }
        scanned += 1;
        if until.is_some_and(|at| Instant::now() >= at) {
            break;
        }
        let name = cleanse.clean(&clipped(&s["name"], FIELD), "Add-on");
        let about_raw = Some(clipped(&s["description"], ABOUT_FIELD)).filter(|d| !d.is_empty())
            .unwrap_or_else(|| clipped(&s["title"], ABOUT_FIELD));
        let about = cleanse.clean(&about_raw, "");
        let hints = &s["behaviorHints"];
        let url = s["url"].as_str().map(str::trim).filter(|u| {
            u.len() <= URL_FIELD && (u.starts_with("http://") || u.starts_with("https://")) && web_url(u)
        }).map(String::from);
        let hash = clipped(&s["infoHash"], 40).to_ascii_lowercase();
        let torrent = url.is_none() && hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        // The rest are pages on other sites and YouTube videos.
        if url.is_none() && !torrent {
            continue;
        }
        let path = url.as_deref().and_then(|u| u.split(['?', '#']).next()).unwrap_or("").to_ascii_lowercase();
        let pieces = path.ends_with(".m3u8") || path.ends_with(".mpd");
        let headers: Vec<(String, String)> = hints["proxyHeaders"]["request"].as_object().into_iter().flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .filter(|(k, v)| !k.is_empty() && k.len() <= 128 && v.len() <= URL_FIELD
                && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !v.contains(['\r', '\n']))
            .filter(|(k, _)| !["host", "range", "content-length", "connection"].contains(&k.to_ascii_lowercase().as_str()))
            .take(32)
            .collect();
        // Its pieces would be asked for without the headers it needs.
        if pieces && !headers.is_empty() {
            continue;
        }
        let first = about.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
        // A renamed file says less of itself than the release it is from.
        let hint_file = cleanse.clean(&clipped(&hints["filename"], FIELD), "");
        let file = Some(hint_file).filter(|f| !f.is_empty() && (super::quality(f) > 0 || super::quality(&first) == 0))
            .or(Some(first).filter(|f| !f.is_empty()))
            .unwrap_or_else(|| name.replace('\n', " "));
        let file = cleanse.clean(&file, "Add-on");
        let all = format!("{file}\n{name}\n{about}");
        let quality = match super::quality(&file) { 0 => super::quality(&all), q => q };
        let label = super::sources::picture(&all).1;
        let res = super::sources::rank_quality(quality);
        let group = clipped(&hints["bingeGroup"], FIELD);
        let group = if group.is_empty() { "-".into() } else { short(&group) };
        let same = if torrent { format!("{hash}:{}", s["fileIdx"]) } else { format!("{}\n{file}", name.lines().next().unwrap_or("")) };
        let mut pick = format!("{res}.{group}.{}", short(&same));
        let twins = picks.entry(pick.clone()).or_insert(0);
        if *twins > 0 {
            pick = format!("{pick}~{twins}");
        }
        *twins += 1;
        let magnet = torrent.then(|| {
            let mut m = format!("magnet:?xt=urn:btih:{hash}&dn={}", crate::search::enc(&file));
            for t in s["sources"].as_array().into_iter().flatten().filter_map(|t| t.as_str()?.strip_prefix("tracker:")).take(20) {
                if t.len() <= URL_FIELD {
                    m.push_str(&format!("&tr={}", crate::search::enc(t)));
                }
            }
            m
        });
        let version = if quality > 0 { label } else { name.lines().last().unwrap_or("").trim().to_string() };
        let version = cleanse.clean(&version, "Add-on");
        out.push(Stream {
            pick, url, magnet, hash: if torrent { hash } else { String::new() }, headers, version,
            size: hints["videoSize"].as_f64().filter(|n| *n > 0.0).map(|n| n as u64).or_else(|| jasktv_engine::release::size_in(&about)),
            seeders: jasktv_engine::release::seeders_in(&about),
            waiting: name.to_ascii_lowercase().contains("download]") || name.contains(['⏳', '⬇']),
            file, quality, pieces, unsaved: path.ends_with(".mpd"), source: String::new(),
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
/// passed on: it holds the address. Sensitive headers stay on the link's own origin, and local destinations are only
/// allowed for the add-on's own authority.
fn look(s: &Stream, time: Duration) -> Look {
    let until = Instant::now() + time;
    let Some(original) = s.url.clone() else { return Look::Not(Did::Broken) };
    let mut at = original.clone();
    let allow = local_authority(&s.source);
    let agent = cached_gated(1, allow, || ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(5)).user_agent("jaskTV"));
    for _ in 0..6 {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        if !web_url(&at) {
            return Look::Not(Did::Broken);
        }
        let mut ask = agent.get(&at).timeout(left).set("Accept-Encoding", "identity").set("Range", "bytes=0-0");
        for (name, value) in headers_for(&at, &original, &s.headers) {
            ask = ask.set(&name, &value);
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
            match r.header("Location").and_then(|to| redirect(&at, to.trim())).filter(|to| web_url(to)) {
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

/// One change to the account's add-on list.
enum Edit {
    Add(Addon),
    Remove(String),
}

pub(super) struct Addons {
    kept: Mutex<Kept>,
    given: Mutex<HashMap<String, Slot>>,
    /// How copies did, by their own keys, and since when.
    did: Mutex<HashMap<String, (i64, Did)>>,
    /// Manifest answers by address, failures included: a broken add-on is not asked on every page.
    manifests: Arc<Mutex<HashMap<String, (Instant, Result<Value, String>)>>>,
    /// Catalog, page and subtitle answers, likewise. Never written to disk: addresses can hold keys.
    resources: Arc<Mutex<HashMap<String, (Instant, Result<Value, String>)>>>,
    /// One fetch at a time for each address, shared by concurrent pages.
    inflight: Arc<Flights>,
    /// One change to the add-on setting at a time: the list is read after the fetch, then edited and written.
    editing: Mutex<()>,
    /// What each add-on's manifest last said it can do, by id: newer than what the saved list has, and written into it.
    learnt: Mutex<HashMap<String, Can>>,
    /// Whether a manifest taught something not yet written into the saved list.
    changed: AtomicBool,
    /// How long a quick answer may take once its request starts, and how long it may wait for a worker first.
    wait: Duration,
    queued: Duration,
    /// How long all of one title's stream lookups may take together.
    stream_wait: Duration,
    file: Option<PathBuf>,
}

impl Default for Addons {
    fn default() -> Self {
        Addons {
            kept: Mutex::new(HashMap::new()),
            given: Mutex::new(HashMap::new()),
            did: Mutex::new(HashMap::new()),
            manifests: Arc::new(Mutex::new(HashMap::new())),
            resources: Arc::new(Mutex::new(HashMap::new())),
            inflight: Arc::new(Mutex::new(HashMap::new())),
            editing: Mutex::new(()),
            learnt: Mutex::new(HashMap::new()),
            changed: AtomicBool::new(false),
            wait: QUICK,
            queued: QUEUED,
            stream_wait: STREAM_WAIT,
            file: None,
        }
    }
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

/// A page's shared batch fetcher: the caches and one time budget, cheap to clone into the fan-out pool's jobs.
#[derive(Clone)]
pub(super) struct BatchFetch {
    manifests: Arc<Mutex<HashMap<String, (Instant, Result<Value, String>)>>>,
    resources: Arc<Mutex<HashMap<String, (Instant, Result<Value, String>)>>>,
    inflight: Arc<Flights>,
    wait: Duration,
    queued: Duration,
}

impl BatchFetch {
    /// The one deadline every lookup in this batch shares.
    pub(super) fn deadline(&self) -> Instant {
        Instant::now() + self.wait
    }
    pub(super) fn manifest(&self, url: &str, deadline: Instant) -> Result<Value, String> {
        manifest_value(&self.manifests, &self.inflight, url, self.wait, self.queued, Some(deadline))
    }
    pub(super) fn manifest_cached(&self, url: &str) -> Option<Result<Value, String>> {
        peek_cache(&self.manifests, url)
    }
    pub(super) fn resource(&self, a: &Addon, res: &str, kind: &str, id: &str, extra: &[(&str, &str)], deadline: Instant) -> Result<Value, String> {
        let url = resource_url(a, res, kind, id, extra);
        resource_value(&self.resources, &self.inflight, &url, self.wait, self.queued, res, Some(deadline))
    }
    pub(super) fn resource_cached(&self, a: &Addon, res: &str, kind: &str, id: &str, extra: &[(&str, &str)]) -> Option<Result<Value, String>> {
        let url = resource_url(a, res, kind, id, extra);
        peek_cache(&self.resources, &url)
    }
}

impl Addons {
    /// The same caches and budget, cloned so a batch's jobs own them.
    pub(super) fn batch(&self) -> BatchFetch {
        BatchFetch { manifests: self.manifests.clone(), resources: self.resources.clone(), inflight: self.inflight.clone(), wait: self.wait, queued: self.queued }
    }

    /// The manifest at an address, validated before it is cached: an empty `{}` is a failure for 20 seconds, not ten minutes.
    fn manifest_answer(&self, url: &str) -> Result<Value, String> {
        manifest_value(&self.manifests, &self.inflight, url, self.wait, self.queued, None)
    }

    /// What an add-on's manifest says it offers, with names that can't repeat its address. What it says it can do is kept.
    pub(super) fn manifest_json(&self, a: &Addon) -> Result<Manifest, String> {
        self.manifest_answer(&a.manifest).and_then(|v| self.manifest_from(a, v))
    }

    fn manifest_from(&self, a: &Addon, v: Value) -> Result<Manifest, String> {
        parse_manifest(&v).map(|mut m| {
            m.name = safe_name(&m.name, &a.manifest);
            for c in &mut m.catalogs {
                if echoes_address(&c.name, &a.manifest) {
                    c.name = "List".into();
                }
            }
            let can = Can::of(&m);
            let mut learnt = self.learnt.lock().unwrap();
            if learnt.insert(a.id.clone(), can) != Some(can) {
                self.changed.store(true, Ordering::Relaxed);
            }
            m
        })
    }

    /// One resource's answer: catalogs, pages and subtitles. A 404 is empty; failures never say the address.
    pub(super) fn resource_json(&self, _core: &Core, a: &Addon, res: &str, kind: &str, id: &str, extra: &[(&str, &str)]) -> Result<Value, String> {
        self.resource_at(a, res, kind, id, extra)
    }

    fn resource_at(&self, a: &Addon, res: &str, kind: &str, id: &str, extra: &[(&str, &str)]) -> Result<Value, String> {
        let url = resource_url(a, res, kind, id, extra);
        resource_value(&self.resources, &self.inflight, &url, self.wait, self.queued, res, None)
    }

    /// What an add-on can do as far as is known: the last manifest read, else what the saved list says.
    fn can(&self, a: &Addon) -> Option<Can> {
        self.learnt.lock().unwrap().get(&a.id).copied().or(a.can)
    }

    fn take_learnt(&self) -> Option<HashMap<String, Can>> {
        let learnt = self.learnt.lock().unwrap();
        if !self.changed.swap(false, Ordering::Relaxed) {
            return None;
        }
        Some(learnt.clone())
    }

    /// Writes what manifests have said into the account's list and the active profile's private list, beside each name,
    /// where it differs. Each list is read again under the lock: a change made meanwhile is kept.
    fn remember(&self, core: &Core) {
        let Some(learnt) = self.take_learnt() else { return; };
        let _one = self.editing.lock().unwrap();
        let mut ok = true;
        let profile = core.link.profile();
        let mut update = |key: &str, mut addons: Vec<Addon>| {
            let mut changed = false;
            for a in &mut addons {
                if let Some(can) = learnt.get(&a.id).filter(|c| a.can != Some(**c)) {
                    a.can = Some(*can);
                    changed = true;
                }
            }
            if changed && put_list(core, key, &addons).is_err() {
                ok = false;
            }
        };
        update(SETTING, shared_list(core));
        update(&private_key(&profile), private_list(core, &profile));
        if !ok {
            self.changed.store(true, Ordering::Relaxed);
        }
    }

    /// Only reads the list when a manifest has taught something new; a failed write is tried again next time.
    fn remember_into(&self, read: impl FnOnce() -> Vec<Addon>, write: impl FnOnce(&[Addon]) -> bool) {
        let Some(learnt) = self.take_learnt() else { return; };
        let _one = self.editing.lock().unwrap();
        let mut addons = read();
        let mut changed = false;
        for a in &mut addons {
            if let Some(can) = learnt.get(&a.id).filter(|c| a.can != Some(**c)) {
                a.can = Some(*can);
                changed = true;
            }
        }
        if changed && !write(&addons) {
            self.changed.store(true, Ordering::Relaxed);
        }
    }

    /// Every installed add-on whose manifest can be read, in the order they were added.
    pub(super) fn manifests(&self, core: &Core) -> Vec<(Addon, Manifest)> {
        let all = self.manifests_of(list(core));
        self.remember(core);
        all
    }

    fn manifests_of(&self, addons: Vec<Addon>) -> Vec<(Addon, Manifest)> {
        let batch = self.batch();
        let deadline = batch.deadline();
        let mut answers: Vec<Option<Result<Value, String>>> = Vec::with_capacity(addons.len());
        let mut jobs: Vec<(usize, Addon)> = Vec::new();
        for (i, a) in addons.iter().enumerate() {
            match batch.manifest_cached(&a.manifest) {
                Some(got) => answers.push(Some(got)),
                None => {
                    answers.push(None);
                    jobs.push((i, a.clone()));
                }
            }
        }
        if !jobs.is_empty() {
            let fetch = batch.clone();
            let got = all_in_parallel(&jobs, move |(_, a)| fetch.manifest(&a.manifest, deadline));
            for ((i, _), got) in jobs.into_iter().zip(got) {
                answers[i] = Some(got);
            }
        }
        addons.into_iter().zip(answers).filter_map(|(a, got)| match got.expect("each manifest asked or ready") {
            Ok(v) => match self.manifest_from(&a, v) {
                Ok(m) => Some((a, m)),
                Err(why) => {
                    eprintln!("api: add-on {}: {why}", a.id);
                    None
                }
            },
            Err(why) => {
                eprintln!("api: add-on {}: {why}", a.id);
                None
            }
        }).collect()
    }

    /// Adds any add-on whose manifest offers something to use. One with a key in its address is kept private to
    /// `profile`; a plain one joins the account's shared list and is shared.
    pub(super) fn add_any(&self, core: &Core, profile: &str, input: &str) -> Result<(), String> {
        if !profile_here(core, profile) {
            return Err("That profile isn’t here any more.".into());
        }
        let v = json!({ "address": input });
        let private = address(input).map(|url| carries_secret(&url)).unwrap_or(false);
        self.change("add", &v, || if private { private_list(core, profile) } else { shared_list(core) }, |addons| {
            if !profile_here(core, profile) {
                return Err("That profile isn’t here any more.".into());
            }
            if private {
                put_list(core, &private_key(profile), addons)
            } else {
                put_list(core, SETTING, addons)
            }
        })
    }

    /// Prepares a list change before the setting is locked, so only the fetching of a manifest is outside the lock.
    fn prepare(&self, action: &str, v: &Value) -> Result<Edit, String> {
        match action {
            "add" => {
                let manifest = address(v["address"].as_str().unwrap_or(""))?;
                // What it says of itself is a sentence already; what went wrong on the way is not.
                let answer = self.manifest_answer(&manifest).map_err(|e| if e.ends_with('.') { e } else { format!("Couldn’t add that add-on: {e}.") })?;
                let m = parse_manifest(&answer)?;
                let addon = Addon::new(&manifest, &m.name).ok_or("That address can’t be used.")?;
                Ok(Edit::Add(Addon { can: Some(Can::of(&m)), ..addon }))
            }
            "remove" => Ok(Edit::Remove(v["id"].as_str().unwrap_or("").to_string())),
            _ => Err("unknown action".into()),
        }
    }

    fn edit(addons: &mut Vec<Addon>, edit: Edit) {
        match edit {
            Edit::Add(addon) => {
                addons.retain(|a| a.id != addon.id);
                addons.push(addon);
            }
            Edit::Remove(id) => addons.retain(|a| a.id != id),
        }
    }

    fn apply(&self, addons: &mut Vec<Addon>, action: &str, v: &Value) -> Result<(), String> {
        let edit = self.prepare(action, v)?;
        Self::edit(addons, edit);
        Ok(())
    }

    /// Serialises the read, edit and write of the list: concurrent requests preserve each other's changes.
    fn change(&self, action: &str, v: &Value, read: impl FnOnce() -> Vec<Addon>, write: impl FnOnce(&[Addon]) -> Result<(), String>)
        -> Result<(), String> {
        let edit = self.prepare(action, v)?;
        let _one = self.editing.lock().unwrap();
        let mut addons = read();
        Self::edit(&mut addons, edit);
        write(&addons)
    }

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

    /// Whether a title may have something from one, the free films included. Only what is known of each add-on is read.
    pub(super) fn may_have(&self, core: &Core, show: bool, tmdb: i64) -> bool {
        every(core, show, tmdb).into_iter().any(|a| self.stream_ready(&a, show) != Some(false))
    }

    /// Whether an add-on is known to serve streams of this kind; None while its manifest hasn't been read, which asks it.
    fn stream_ready(&self, a: &Addon, show: bool) -> Option<bool> {
        if a.id == crate::free::ADDON {
            return Some(true);
        }
        self.can(a).map(|can| can.streams(show))
    }

    fn has_streams(&self, core: &Core, show: bool) -> bool {
        list(core).into_iter().any(|a| self.stream_ready(&a, show) != Some(false))
    }

    /// Those allowed to be asked for streams: all but the ones known to have none. With `ask`, a manifest not read yet is
    /// read first; if that fails or is slow the add-on is asked all the same, as it was before there were manifests.
    fn stream_addons(&self, addons: Vec<Addon>, show: bool, ask: bool) -> Vec<Addon> {
        if ask {
            let unknown: Vec<Addon> = addons.iter().filter(|a| self.stream_ready(a, show).is_none()).cloned().collect();
            if !unknown.is_empty() {
                let _ = self.manifests_of(unknown);
            }
        }
        addons.into_iter().filter(|a| self.stream_ready(a, show) != Some(false)).collect()
    }

    /// The streams of a film or an episode. `ask`: also from add-ons whose answer isn't kept, within one deadline.
    pub(super) fn find(&self, core: &Core, show: bool, tmdb: i64, at: Option<(i64, i64)>, ask: bool) -> Found {
        let found = self.find_in(every(core, show, tmdb), show, tmdb, at, ask, || details(core, show, tmdb).and_then(|d| d["imdb"].as_str().map(String::from)));
        self.remember(core);
        found
    }

    fn find_in(&self, addons: Vec<Addon>, show: bool, tmdb: i64, at: Option<(i64, i64)>, ask: bool, imdb: impl FnOnce() -> Option<String>) -> Found {
        let until = Instant::now() + self.stream_wait;
        let mut found = Found { whole: true, ..Default::default() };
        let (own, addons): (Vec<Addon>, Vec<Addon>) = addons.into_iter().partition(|a| a.id == crate::free::ADDON);
        found.streams.extend(own.into_iter().map(|a| (a, Arc::new(free(tmdb)))));
        if addons.is_empty() || (show && at.is_none()) {
            return found;
        }
        let addons = self.stream_addons(addons, show, ask);
        if addons.is_empty() {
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
        let kind = if show { "series" } else { "movie" };
        enum StreamMsg {
            Began(usize),
            Done(usize, Result<Arc<Vec<Stream>>, String>),
        }
        let (tx, rx) = std::sync::mpsc::channel::<StreamMsg>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut answers: Vec<Option<Result<Arc<Vec<Stream>>, String>>> = Vec::with_capacity(addons.len());
        let mut started: Vec<bool> = Vec::with_capacity(addons.len());
        let mut waiting = 0;
        for (i, (a, held)) in addons.iter().zip(&held).enumerate() {
            match held {
                Some(known) => {
                    answers.push(Some(known.clone().ok_or_else(String::new)));
                    started.push(false);
                }
                None => {
                    answers.push(None);
                    started.push(false);
                    waiting += 1;
                    let url = resource_url(a, "stream", kind, &id, &[]);
                    let manifest = a.manifest.clone();
                    let (tx, cancelled) = (tx.clone(), cancelled.clone());
                    let sent = stream_workers().lock().unwrap().send(Box::new(move || {
                        if cancelled.load(Ordering::Relaxed) || Instant::now() >= until {
                            return;
                        }
                        let _ = tx.send(StreamMsg::Began(i));
                        let got = stream_answer(&url, until, &manifest);
                        let _ = tx.send(StreamMsg::Done(i, got));
                    }));
                    if sent.is_err() {
                        answers[i] = Some(Err("it didn’t answer".into()));
                        waiting -= 1;
                    }
                }
            }
        }
        while waiting > 0 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match rx.recv_timeout(left) {
                Ok(StreamMsg::Began(i)) => started[i] = true,
                Ok(StreamMsg::Done(i, got)) => {
                    answers[i] = Some(got);
                    waiting -= 1;
                }
                Err(_) => break,
            }
        }
        cancelled.store(true, Ordering::Relaxed);
        let mut kept = self.kept.lock().unwrap();
        for (i, (a, answer)) in addons.into_iter().zip(answers).enumerate() {
            match answer {
                Some(Ok(s)) => {
                    kept.entry(place(&a)).or_insert_with(|| (Instant::now(), Some(s.clone())));
                    found.streams.push((a, s));
                }
                Some(Err(why)) => {
                    if !why.is_empty() {
                        eprintln!("api: add-on {}: {why}", a.id);
                    }
                    kept.entry(place(&a)).or_insert_with(|| (Instant::now(), None));
                    found.silent.push(a.name);
                }
                None if started[i] => {
                    let why = "it didn’t answer";
                    eprintln!("api: add-on {}: {why}", a.id);
                    kept.entry(place(&a)).or_insert_with(|| (Instant::now(), None));
                    found.silent.push(a.name);
                }
                None => {
                    found.whole = false;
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
        let opened = self.open(|| every(core, title.show, title.tmdb), &title, largest(core, title.show), here, &imdb, &look);
        self.remember(core);
        opened
    }

    /// `look`: how a link is looked at; a test has its own. `addons` is only built when the answer isn't at hand, since a
    /// player asks for the same link several times.
    fn open(&self, addons: impl FnOnce() -> Vec<Addon>, key: &Key, largest: Option<u64>, here: bool, imdb: &dyn Fn() -> Option<String>,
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
        let open = self.first_film(addons(), key, largest, here, imdb, look);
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
        let (mut tried, mut waiting, mut torrents, mut silent, mut shut) = (0, false, false, Vec::new(), false);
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
                        let out = if here { to } else { url.clone() };
                        let headers = headers_for(&out, url, &c.stream.headers);
                        return Ok(Open { url: out, headers, copy: c.key, note });
                    }
                    Look::Not(did) => {
                        eprintln!("api: add-on {}: a copy won't play: {}", c.addon.id, did.word());
                        if did == Did::Account {
                            out.push(&c.addon.id);
                            shut = true;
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
            true => "An add-on couldn’t get into its service. Check your account there.".into(),
            false if tried > 0 => "None of the copies would play.".into(),
            false if waiting => "No copy is ready. Choose one in Sources to have its service fetch it.".into(),
            false if torrents => "This is only there as torrents, and none would start by itself. Choose one in Sources.".into(),
            false if !silent.is_empty() => format!("{} didn’t answer.", silent.join(" and ")),
            false => "Your add-ons have nothing for this that plays.".into(),
        })
    }

    /// Whether the add-ons have a torrent for it: asked when the answer isn't kept, since Play can reach here
    /// after the copies it had were let go.
    pub(super) fn has_torrents(&self, core: &Core, key: &Key) -> bool {
        self.find(core, key.show, key.tmdb, key.at, true).streams.iter().any(|(_, s)| s.iter().any(|s| s.magnet.is_some()))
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
        let profile = core.link.profile();
        if action == "remove" {
            let id = v["id"].as_str().unwrap_or("").to_string();
            let _one = self.editing.lock().unwrap();
            let mut shared = shared_list(core);
            let before = shared.len();
            shared.retain(|a| a.id != id);
            let shared_done = if shared.len() != before { put_list(core, SETTING, &shared) } else { Ok(()) };
            if let Err(e) = shared_done {
                return (400, json!({ "error": e }));
            }
            let key = private_key(&profile);
            let mut own = private_list(core, &profile);
            let before = own.len();
            own.retain(|a| a.id != id);
            let private_done = if own.len() != before { put_list(core, &key, &own) } else { Ok(()) };
            return match private_done {
                Ok(()) => (200, self.status(core)),
                Err(e) => (400, json!({ "error": e })),
            };
        }
        let private_add = action == "add" && address(v["address"].as_str().unwrap_or("")).is_ok_and(|url| carries_secret(&url));
        let key = if private_add { private_key(&profile) } else { SETTING.to_string() };
        let done = self.change(action, &v, || if private_add { private_list(core, &profile) } else { shared_list(core) }, |addons| {
            put_list(core, &key, addons)
        });
        match done {
            Ok(()) => (200, self.status(core)),
            Err(e) => (400, json!({ "error": e })),
        }
    }

    /// Passes a stream on that must be asked for with headers a player isn't given. Redirects are followed here so
    /// each hop gets the destination policy and only the headers still belonging to its origin.
    pub(super) fn serve(&self, request: tiny_http::Request, url: &str, headers: &[(String, String)]) {
        let method = request.method().as_str().to_string();
        let original = url.to_string();
        let allow = local_authority(url);
        let agent = cached_gated(2, allow, || ureq::AgentBuilder::new().redirects(0)
            .timeout_connect(Duration::from_secs(6)).timeout_read(Duration::from_secs(30)));
        let mut at = original.clone();
        let reply = 'hops: loop {
            for _ in 0..8 {
                if !web_url(&at) {
                    let _ = request.respond(tiny_http::Response::empty(502));
                    return;
                }
                let mut ask = agent.request(&method, &at).set("Accept-Encoding", "identity");
                for (name, value) in headers_for(&at, &original, headers) {
                    ask = ask.set(&name, &value);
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
                if (300..400).contains(&reply.status()) {
                    let Some(to) = reply.header("Location").and_then(|l| redirect(&at, l.trim())).filter(|to| web_url(to)) else {
                        let _ = request.respond(tiny_http::Response::empty(502));
                        return;
                    };
                    at = to;
                    continue;
                }
                break 'hops reply;
            }
            let _ = request.respond(tiny_http::Response::empty(502));
            return;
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
    let rows = list_episodes(tmdb, &lists, &positions_of(positions, true, tmdb), follow, policy, &today);
    only_torrents_unless(rows, core.api.addons.has_streams(core, true))
}

/// The rows a torrent plays from need no add-on; the others only make sense where one may have streams.
fn only_torrents_unless(rows: Vec<Value>, streams: bool) -> Vec<Value> {
    if streams { rows } else { rows.into_iter().filter(|e| e["origin"] == "torrent").collect() }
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
mod secret_tests {
    use super::*;

    #[test]
    fn plain_addon_addresses_are_shared_and_configured_ones_are_credentials() {
        for plain in ["https://one.example/manifest.json", "https://torrentio.strem.fun/stream/manifest.json"] {
            assert!(!carries_secret(plain), "{plain}");
        }
        for configured in [
            "https://two.example/key/manifest.json",
            "https://one.example/manifest.json?token=secret",
            "https://user:pass@one.example/manifest.json",
            "https://one.example/debrid=KEY/manifest.json",
        ] {
            assert!(carries_secret(configured), "{configured}");
        }
        assert_ne!(private_key("main"), SETTING);
    }
}

#[cfg(test)]
#[path = "addons_tests.rs"]
mod tests;
