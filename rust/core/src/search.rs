//! Finding and playing copies: Prowlarr searches, ranking, and TorrServer playback. Answers in the Stremio add-on
//! shape, which zedTV's add-on support already reads (and Stremio can use too).

use crate::Config;
use jasktv_engine::release::{
    covers_episode, hash_of, is_episode_file, is_video, names_title, rank, Release,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Searches, titles and chosen files, each kept for a while; swept as it's written so it can't grow without bound.
#[derive(Default)]
struct Cache {
    entries: Mutex<HashMap<String, (Instant, Cached)>>,
}

#[derive(Clone)]
enum Cached {
    Releases(Vec<Release>),
    Meta(Option<(String, u32)>),
    File(u64),
    LinkHash(Option<String>),
}

impl Cache {
    fn get(&self, key: &str) -> Option<Cached> {
        let map = self.entries.lock().unwrap();
        map.get(key)
            .filter(|(until, _)| Instant::now() < *until)
            .map(|(_, v)| v.clone())
    }
    fn set(&self, key: String, value: Cached, ttl: Duration) {
        let mut map = self.entries.lock().unwrap();
        if map.len() > 2000 {
            let now = Instant::now();
            map.retain(|_, (until, _)| now < *until);
        }
        map.insert(key, (Instant::now() + ttl, value));
    }
}

pub struct Search {
    cfg: Config,
    http: ureq::Agent,
    cache: Cache,
    services: std::sync::Arc<crate::services::Services>,
    /// Core's own torrent engine, where there's no TorrServer to do it.
    engine: Option<crate::torrents::Engine>,
}

/// What a title is called, to search sites that don't know IMDb ids.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub names: Vec<String>,
    /// 0: not known.
    pub year: u32,
}

impl Named {
    /// From TMDB's details (api.rs): its English name, and the one it was made under where that can be searched for.
    pub fn from_details(d: &Value) -> Option<Self> {
        let mut names: Vec<String> = Vec::new();
        for name in [&d["title"], &d["originalTitle"]].into_iter().filter_map(Value::as_str) {
            // Release names are in Latin letters, and only those are compared.
            let latin = name.chars().filter(|c| c.is_alphabetic()).all(|c| (c as u32) < 0x250) && name.chars().any(|c| c.is_ascii_alphanumeric());
            if latin && !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                names.push(name.to_string());
            }
        }
        (!names.is_empty()).then(|| Named { names, year: d["year"].as_u64().unwrap_or(0) as u32 })
    }
}

impl Search {
    pub fn new(cfg: Config, services: std::sync::Arc<crate::services::Services>) -> Self {
        // Redirects are for the player to follow, never core.
        let http = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirects(0)
            .build();
        // Not on the phone and TV: they play torrents through a PC or a home server.
        let engine = (!cfg!(target_os = "android") && cfg.torrserver_url == crate::TORRSERVER_HERE && !services.manages(crate::services::Kind::TorrServer))
            .then(|| crate::torrents::Engine::new(crate::base_dir().join("cache").join("torrents"), (cfg.torrent_cache_gb * 1e9) as u64));
        Search {
            engine,
            cfg,
            http,
            cache: Cache::default(),
            services,
        }
    }

    /// Prowlarr's key: from the config, else from the Prowlarr core runs.
    fn prowlarr_key(&self) -> String {
        if !self.cfg.prowlarr_key.is_empty() {
            return self.cfg.prowlarr_key.clone();
        }
        self.services.prowlarr_key().unwrap_or_default()
    }

    fn prowlarr_url(&self) -> String {
        if !self.cfg.prowlarr_url.is_empty() {
            return self.cfg.prowlarr_url.clone();
        }
        if self.services.manages(crate::services::Kind::Prowlarr) {
            format!("http://127.0.0.1:{}", crate::services::PROWLARR_PORT)
        } else {
            String::new()
        }
    }

    pub fn manifest(&self) -> Value {
        json!({
            "id": "app.jasktv.core", "version": env!("CARGO_PKG_VERSION"), "name": "jasktv-core",
            "description": "Your Prowlarr indexers, streamed through your TorrServer.",
            "resources": ["stream"], "types": ["movie", "series"], "idPrefixes": ["tt"], "catalogs": []
        })
    }

    pub fn health(&self) -> (bool, bool) {
        // An app's Prowlarr starts with the search that needs it.
        let resting = self.services.starts_when_needed() && self.services.manages(crate::services::Kind::Prowlarr) && self.cfg.prowlarr_url.is_empty();
        let ok = |url: String| {
            !url.is_empty()
                && match self.http.get(&url).call() {
                    Ok(_) => true,
                    Err(ureq::Error::Status(code, _)) => code < 500,
                    Err(_) => false,
                }
        };
        let key = self.prowlarr_key();
        (
            !key.is_empty() && resting || !key.is_empty()
                && ok(format!(
                    "{}/api/v1/health?apikey={}",
                    self.prowlarr_url(),
                    enc(&key)
                )),
            self.has_engine() || ok(format!("{}/echo", self.cfg.torrserver_url)),
        )
    }

    /// Stremio's /stream/{type}/{id}.json: the ranked releases, as links to /play under [base].
    pub fn streams(&self, kind: &str, id: &str, base: &str) -> Value {
        let empty = json!({ "streams": [] });
        let Some(id) = id.strip_suffix(".json") else {
            return empty;
        };
        let mut it = id.split(':');
        let imdb = it.next().unwrap_or_default();
        let season: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let episode: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let valid = imdb.len() > 2
            && imdb.starts_with("tt")
            && imdb[2..].chars().all(|c| c.is_ascii_digit());
        if !valid || !(kind == "movie" || (kind == "series" && season > 0 && episode > 0)) {
            return empty;
        }

        let releases = self.releases(kind, imdb, season, episode, None);
        let streams: Vec<Value> = releases.iter().map(|r| {
            let mut q = format!("link={}&name={}", enc(&r.link), enc(&r.name));
            if season > 0 { q.push_str(&format!("&s={season}&e={episode}")); }
            let label = r.label();
            json!({
                "name": format!("jasktv-core\n{label}"),
                "title": format!("{}\n{}", r.name, r.details()),
                "url": format!("{base}/play/{}?{q}", if r.hash.is_empty() { "link" } else { &r.hash }),
                "behaviorHints": { "bingeGroup": format!("jasktv-core|{label}"), "filename": r.name, "notWebReady": true }
            })
        }).collect();
        json!({ "streams": streams, "cacheMaxAge": 600 })
    }

    /// The ranked releases of a film ("movie", episode 0) or an episode ("series"), kept 15 minutes (a miss 2).
    pub fn releases(&self, kind: &str, imdb: &str, season: u32, episode: u32, named: Option<Named>) -> Vec<Release> {
        let key = format!("releases|{imdb}|{season}|{episode}");
        if let Some(Cached::Releases(r)) = self.cache.get(&key) {
            return r;
        }
        let ranked = rank(self.find(kind, imdb, season, episode, named), self.cfg.max_results);
        // A miss is kept briefly (indexers can be down); a hit for longer.
        let ttl = if ranked.is_empty() { 120 } else { 900 };
        self.cache.set(
            key,
            Cached::Releases(ranked.clone()),
            Duration::from_secs(ttl),
        );
        ranked
    }

    /// What the torrent playing a key is doing: core's own engine by hash and file, else TorrServer as far as it says.
    /// `link`, `season` and `episode` are the ones `play` chose the file with, so its cache knows the file index.
    pub fn torrent_stats(&self, link: &str, season: u32, episode: u32, hash: &str) -> Value {
        let index = match self.cache.get(&format!("file|{link}|{season}|{episode}")) {
            Some(Cached::File(i)) => Some(i as usize),
            _ => None,
        };
        if let Some(engine) = &self.engine {
            // What the link opened as wins: a .torrent release has a short key hash, and after.<old> may open another torrent.
            let real = engine.hash(link).unwrap_or_else(|| hash.to_string());
            return match jasktv_torrent::Stats::live(&real, index) {
                Some(live) => json!({
                    "found": true, "source": "engine", "name": null,
                    "peers": live.peers, "known": live.known,
                    "fetched": live.fetched, "given": live.given, "speed": live.speed,
                    "size": live.size, "have": live.have, "ahead": live.ahead,
                }),
                None => json!({ "found": false }),
            };
        }
        // TorrServer lists a .torrent by its real infohash; a Prowlarr release's key hash is only 10 characters.
        let real = if hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            hash.to_string()
        } else {
            self.link_hash(link).unwrap_or_else(|| hash.to_string())
        };
        self.torrserver_stats(&real, index)
    }

    /// A .torrent link's real infohash, fetched and parsed once.
    fn link_hash(&self, link: &str) -> Option<String> {
        let key = format!("hash|{link}");
        if let Some(Cached::LinkHash(h)) = self.cache.get(&key) {
            return h;
        }
        let h = crate::torrents::infohash(link);
        self.cache.set(key, Cached::LinkHash(h.clone()), Duration::from_secs(if h.is_some() { 6 * 3600 } else { 60 }));
        h
    }

    /// TorrServer's own figures from its list action: speed, peers, loaded bytes and the file's size when it gives them.
    fn torrserver_stats(&self, hash: &str, index: Option<usize>) -> Value {
        let base = self.cfg.torrserver_url.trim_end_matches('/');
        if base.is_empty() { return json!({ "found": false }); }
        static HTTP: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let http = HTTP.get_or_init(|| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(1)).timeout(Duration::from_secs(2)).build());
        let answer: Value = match http.post(&format!("{base}/torrents")).send_json(json!({ "action": "list" })) {
            Ok(r) => match r.into_json::<Value>() { Ok(v) => v, Err(_) => return json!({ "found": false }) },
            Err(_) => return json!({ "found": false }),
        };
        let Some(t) = answer.as_array().and_then(|all| all.iter().find(|t| t["hash"].as_str().is_some_and(|h| h.eq_ignore_ascii_case(hash)))) else {
            return json!({ "found": false });
        };
        let file = index.and_then(|i| t["file_stats"].as_array()?.iter().find(|f| f["id"].as_u64() == Some(i as u64)));
        let size = file.and_then(|f| f["length"].as_u64()).or_else(|| t["torrent_size"].as_u64());
        // `stat` is TorrServer's state number, not bytes: only what it says is loaded is how much is here.
        let have = t["loaded_size"].as_u64();
        let known = t["total_peers"].as_u64().or_else(|| Some(t["seeders"].as_u64()?.saturating_add(t["leechers"].as_u64()?)));
        json!({
            "found": true, "source": "torrserver",
            "name": t["name"].as_str().or_else(|| t["title"].as_str()).filter(|s| !s.is_empty()),
            "peers": t["active_peers"].as_u64(), "known": known,
            "fetched": null, "given": null,
            "speed": t["download_speed"].as_f64(),
            "size": size, "have": have, "ahead": null,
        })
    }

    /// Whether Prowlarr is set up at all (so a client can say "no torrent search" rather than "nothing found").
    pub fn can_search(&self) -> bool {
        !self.prowlarr_url().is_empty() && !self.prowlarr_key().is_empty()
    }

    fn has_engine(&self) -> bool {
        self.engine.is_some()
    }

    /// Answers with a torrent's file from core's own engine, or gives the request back.
    pub fn respond_torrent(&self, request: tiny_http::Request, q: &HashMap<String, String>) -> Option<tiny_http::Request> {
        let (Some(engine), Some(link), Some(index)) = (&self.engine, q.get("link"), q.get("index").and_then(|i| i.parse().ok())) else {
            return Some(request);
        };
        engine.respond(request, link, index);
        None
    }

    /// Whether a torrent can be played here: by core itself, with a TorrServer that core runs, or one the user named.
    pub fn can_play(&self) -> bool {
        self.has_engine() || self.can_search() || self.services.manages(crate::services::Kind::TorrServer) || !self.torrserver_is_here()
    }

    /// Prowlarr by IMDb id, which few sites know, and by name at the same time. `named`: what TMDB calls it; without
    /// that, Cinemeta's name and year, which can be another country's (2004 for City of God, of 2002).
    fn find(&self, kind: &str, imdb: &str, season: u32, episode: u32, named: Option<Named>) -> Vec<Release> {
        if self.prowlarr_url().is_empty() || self.prowlarr_key().is_empty() {
            return Vec::new();
        }
        let series = kind == "series";
        let (categories, search_type) = if series {
            ("5000", "tvsearch")
        } else {
            ("2000", "movie")
        };
        let mut by_id = format!("{{ImdbId:{imdb}}}");
        if series {
            by_id.push_str(&format!("{{Season:{season}}}{{Episode:{episode}}}"));
        }
        let named = named.or_else(|| self.meta(kind, imdb).map(|(name, year)| Named { names: vec![name], year }));
        let (names, year) = named.map_or((vec![], 0), |n| (n.names, n.year));
        let queries: Vec<String> = names.iter().flat_map(|name| {
            if series {
                // The episode, and the packs of its season.
                vec![format!("{name} S{season:02}E{episode:02}"), format!("{name} S{season:02}")]
            } else if year > 0 {
                vec![format!("{name} {year}")]
            } else {
                vec![name.clone()]
            }
        }).collect();
        let (mut found, by_name) = std::thread::scope(|s| {
            let id = s.spawn(|| self.prowlarr(&by_id, search_type, categories));
            let all: Vec<_> = queries.iter().map(|q| s.spawn(|| self.prowlarr(q, "search", categories))).collect();
            let by_name: Vec<Release> = all.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect();
            (id.join().unwrap_or_default(), by_name)
        });
        let years: Vec<String> = if year > 0 && !series { (year - 1..=year + 1).map(|y| y.to_string()).collect() } else { vec![] };
        found.extend(by_name.into_iter().filter(|r| {
            names.iter().any(|n| names_title(&r.name, n)) && (years.is_empty() || years.iter().any(|y| r.name.contains(y.as_str())))
        }));
        if series {
            found.retain(|r| covers_episode(&r.name, season, episode));
        }
        found
    }

    /// One search across every indexer Prowlarr has, torrents only.
    fn prowlarr(&self, query: &str, search_type: &str, categories: &str) -> Vec<Release> {
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct Item {
            title: String,
            indexer: String,
            size: f64,
            seeders: Option<f64>,
            info_hash: Option<String>,
            magnet_url: Option<String>,
            download_url: Option<String>,
            protocol: Option<String>,
        }
        let url = format!(
            "{}/api/v1/search?query={}&type={search_type}&categories={categories}&limit=100",
            self.prowlarr_url(),
            enc(query)
        );
        if self.cfg.prowlarr_url.is_empty() && !self.services.ready(Duration::from_secs(30)) {
            eprintln!("prowlarr {query:?}: it didn't start");
            return Vec::new();
        }
        let items: Vec<Item> = match self
            .http
            .get(&url)
            .set("X-Api-Key", &self.prowlarr_key())
            .call()
        {
            Ok(response) => match response.into_json() {
                Ok(items) => items,
                Err(e) => {
                    eprintln!("prowlarr {query:?}: {e}");
                    return Vec::new();
                }
            },
            Err(e) => {
                eprintln!("prowlarr {query:?}: {e}");
                return Vec::new();
            }
        };
        items
            .into_iter()
            .filter_map(|it| {
                if it
                    .protocol
                    .as_deref()
                    .is_some_and(|p| !p.eq_ignore_ascii_case("torrent"))
                {
                    return None;
                }
                let magnet = it.magnet_url.filter(|m| m.starts_with("magnet:"));
                let mut hash = it.info_hash.unwrap_or_default().to_ascii_lowercase();
                if hash.is_empty() {
                    hash = magnet.as_deref().map(hash_of).unwrap_or_default();
                }
                let link = magnet
                    .or_else(|| {
                        (!hash.is_empty())
                            .then(|| format!("magnet:?xt=urn:btih:{hash}&dn={}", enc(&it.title)))
                    })
                    // A .torrent through Prowlarr: TorrServer fetches it.
                    .or(it.download_url.filter(|d| !d.is_empty()))?;
                Some(Release {
                    name: it.title,
                    indexer: it.indexer,
                    size: it.size.max(0.0) as u64,
                    seeders: it.seeders.unwrap_or(0.0).max(0.0) as u64,
                    hash,
                    link,
                })
            })
            .collect()
    }

    /// A title's name and year from Cinemeta (Stremio's public metadata add-on), kept for a day.
    fn meta(&self, kind: &str, imdb: &str) -> Option<(String, u32)> {
        let key = format!("meta|{imdb}");
        if let Some(Cached::Meta(m)) = self.cache.get(&key) {
            return m;
        }
        let found = self
            .http
            .get(&format!(
                "https://v3-cinemeta.strem.io/meta/{kind}/{imdb}.json"
            ))
            .call()
            .ok()
            .and_then(|r| r.into_json::<Value>().ok())
            .and_then(|v| {
                let meta = v.get("meta")?;
                let name = meta.get("name")?.as_str()?.to_string();
                let year_text = meta
                    .get("year")
                    .or(meta.get("releaseInfo"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let year = year_text
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0);
                Some((name, year))
            });
        self.cache.set(
            key,
            Cached::Meta(found.clone()),
            Duration::from_secs(86_400),
        );
        found
    }

    /// Asks TorrServer which file to play (the episode in a pack, else the largest video) and returns TorrServer's
    /// stream address for it, for a redirect. On play rather than on search: finding a torrent's files takes seconds.
    pub fn play(&self, q: &HashMap<String, String>, host: &str) -> Result<String, (u16, String)> {
        let link = q
            .get("link")
            .filter(|l| !l.is_empty())
            .ok_or((400, "link missing".to_string()))?;
        // Without TorrServer there is no file list to choose from.
        if self.cfg.torrserver_url.trim().is_empty() {
            return Err((503, "TorrServer isn't set up.".into()));
        }
        let season: u32 = q.get("s").and_then(|s| s.parse().ok()).unwrap_or(0);
        let episode: u32 = q.get("e").and_then(|s| s.parse().ok()).unwrap_or(0);
        let name: String = q
            .get("name")
            .map(|n| n.chars().take(80).collect())
            .unwrap_or_else(|| "video".into());
        let key = format!("file|{link}|{season}|{episode}");
        let index = match self.cache.get(&key) {
            Some(Cached::File(i)) => i,
            _ => {
                let i = self
                    .pick_file(link, season, episode)
                    .map_err(|e| (502, format!("That torrent couldn't be opened: {e}")))?;
                self.cache
                    .set(key, Cached::File(i), Duration::from_secs(6 * 3600));
                i
            }
        };
        let public = if !self.cfg.torrserver_public_url.is_empty() {
            self.cfg.torrserver_public_url.clone()
        } else if self.torrserver_is_here() {
            // Core itself opens it where it is; anyone else reads it through core.
            if host != "127.0.0.1" || self.has_engine() {
                // The name is only for the player to show. Core splits addresses at a slash, written "%2F" too.
                return Ok(format!(
                    "/torrent/{}?link={}&index={index}",
                    enc(&name.replace(['/', '\\'], "-")),
                    enc(link)
                ));
            }
            self.cfg.torrserver_url.clone()
        } else {
            // The machine the device reached core on, on TorrServer's port.
            let port = self
                .cfg
                .torrserver_url
                .rsplit_once(':')
                .map(|(_, p)| p.trim_end_matches('/'))
                .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or("8090");
            format!("http://{}:{port}", host_only(host))
        };
        Ok(format!(
            "{public}/stream/{}?link={}&index={index}&play",
            enc(&name),
            enc(link)
        ))
    }

    /// TorrServer on this machine, which only this machine reaches.
    fn torrserver_is_here(&self) -> bool {
        let at = self.cfg.torrserver_url.split_once("://").map_or("", |(_, r)| r);
        matches!(host_only(at), "127.0.0.1" | "localhost" | "[::1]")
    }

    /// Where TorrServer streams the file a `/torrent/<name>?link=…&index=…` address stands for.
    pub fn torrent_file(&self, name: &str, q: &HashMap<String, String>) -> Option<String> {
        let link = q.get("link").filter(|l| !l.is_empty())?;
        let index: u64 = q.get("index")?.parse().ok()?;
        self.torrserver_is_here().then(|| {
            format!(
                "{}/stream/{}?link={}&index={index}&play",
                self.cfg.torrserver_url,
                enc(name),
                enc(link)
            )
        })
    }

    fn pick_file(&self, link: &str, season: u32, episode: u32) -> Result<u64, String> {
        #[derive(Deserialize)]
        struct Stat {
            #[serde(default)]
            file_stats: Vec<File>,
        }
        #[derive(Deserialize)]
        struct File {
            id: u64,
            #[serde(default)]
            path: String,
            #[serde(default)]
            length: u64,
        }
        let own = match &self.engine {
            Some(engine) => Some(Stat {
                file_stats: engine.files(link)?.into_iter().map(|f| File { id: f.index as u64, path: f.path, length: f.len }).collect(),
            }),
            None => None,
        };
        let url = format!(
            "{}/stream/stat?link={}&stat",
            self.cfg.torrserver_url,
            enc(link)
        );
        let stat: Stat = match own {
            Some(stat) => stat,
            None => self
                .http
                .get(&url)
                .call()
                .map_err(|e| e.to_string())?
                .into_json()
                .map_err(|e| e.to_string())?,
        };
        let best = stat
            .file_stats
            .iter()
            .filter(|f| {
                is_video(&f.path) && (season == 0 || is_episode_file(&f.path, season, episode))
            })
            .max_by_key(|f| f.length);
        match best {
            Some(f) => Ok(f.id),
            None if season > 0 => Err(format!(
                "no file for S{season:02}E{episode:02} in that torrent"
            )),
            None => stat
                .file_stats
                .first()
                .map(|f| f.id)
                .ok_or_else(|| "no files yet (no peers?)".into()),
        }
    }
}

/// "192.168.1.20:7000" → "192.168.1.20"; "[fe80::1]:7000" → "[fe80::1]".
pub fn host_only(host: &str) -> &str {
    if host.starts_with('[') {
        return host.split_inclusive(']').next().unwrap_or(host);
    }
    match host.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    }
}

/// Percent-encodes everything but unreserved characters.
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod named_tests {
    use super::*;

    #[test]
    fn a_title_is_searched_for_by_the_names_releases_use() {
        let named = |title: &str, original: &str| Named::from_details(&json!({ "title": title, "originalTitle": original, "year": 2002 })).unwrap();
        assert_eq!(named("City of God", "Cidade de Deus"), Named { names: vec!["City of God".into(), "Cidade de Deus".into()], year: 2002 });
        assert_eq!(named("Spirited Away", "千と千尋の神隠し").names, ["Spirited Away"], "nothing would be compared, and everything would do");
        assert_eq!(named("Heat", "HEAT").names, ["Heat"]);
        assert_eq!(Named::from_details(&json!({ "title": null })), None);
    }
}

#[cfg(test)]
mod torrent_stats_tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jasktv-search-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn torrentserver_figures_come_from_its_list_action_and_its_own_fields() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let stat_only = "fedcba9876543210fedcba9876543210fedcba98";
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        std::thread::spawn(move || {
            for mut r in server.incoming_requests() {
                use std::io::Read;
                let mut body = String::new();
                let _ = r.as_reader().read_to_string(&mut body);
                let list = r.method().as_str() == "POST" && r.url() == "/torrents"
                    && serde_json::from_str::<Value>(&body).ok().is_some_and(|v| v["action"] == "list");
                if !list {
                    let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
                    continue;
                }
                let answer = json!([
                    { "hash": hash, "title": "Film.2020.1080p.mkv", "stat": 3, "loaded_size": 3_000_000_000u64,
                      "torrent_size": 4_000_000_000u64, "download_speed": 1_250_000.0, "active_peers": 4, "total_peers": 20,
                      "file_stats": [{ "id": 0, "path": "Film.mkv", "length": 4_000_000_000u64, "bytes_completed": 2_000_000_000u64 }] },
                    { "hash": stat_only, "title": "Other.mkv", "stat": 3, "torrent_size": 100u64,
                      "download_speed": 0.0, "active_peers": 0, "total_peers": 0 }
                ]);
                let _ = r.respond(tiny_http::Response::from_string(answer.to_string()));
            }
        });
        let dir = temp_dir("torrserver");
        let cfg = crate::Config { torrserver_url: base, ..Default::default() };
        let services = std::sync::Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let search = Search::new(cfg, services);
        assert!(search.engine.is_none(), "this test reaches TorrServer");
        search.cache.set("file|http://example.test/film.torrent|0|0".into(), Cached::File(0), Duration::from_secs(60));
        let v = search.torrent_stats("http://example.test/film.torrent", 0, 0, hash);
        assert_eq!((v["found"].as_bool(), v["source"].as_str()), (Some(true), Some("torrserver")));
        assert_eq!(v["speed"].as_f64(), Some(1_250_000.0));
        assert_eq!((v["peers"].as_u64(), v["known"].as_u64()), (Some(4), Some(20)));
        assert_eq!(v["have"].as_u64(), Some(3_000_000_000), "loaded_size is how much is here, not file bytes or stat");
        assert_eq!(v["size"].as_u64(), Some(4_000_000_000));
        assert_eq!(v["name"].as_str(), Some("Film.2020.1080p.mkv"));
        let v = search.torrent_stats("http://example.test/other.torrent", 0, 0, stat_only);
        assert_eq!(v["found"].as_bool(), Some(true));
        assert!(v["have"].is_null(), "a state number is not bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_short_key_hash_asks_torrserver_by_the_torrent_files_real_hash() {
        let mut info = b"d6:lengthi4000e4:name4:file12:piece lengthi16384e6:pieces20:".to_vec();
        info.extend(std::iter::repeat_n(0u8, 20));
        info.push(b'e');
        let torrent = [b"d4:info".as_slice(), &info, b"e"].concat();
        use sha1::{Digest, Sha1};
        let hash: String = Sha1::digest(&info).iter().map(|b| format!("{b:02x}")).collect();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        use std::sync::atomic::{AtomicUsize, Ordering};
        let fetched = std::sync::Arc::new(AtomicUsize::new(0));
        let gets = fetched.clone();
        let (h, bytes) = (hash.clone(), torrent);
        std::thread::spawn(move || {
            for mut r in server.incoming_requests() {
                use std::io::Read;
                let url = r.url().to_string();
                let mut body = String::new();
                let _ = r.as_reader().read_to_string(&mut body);
                let answer = if url == "/film.torrent" {
                    gets.fetch_add(1, Ordering::Relaxed);
                    let _ = r.respond(tiny_http::Response::from_data(bytes.clone()));
                    continue;
                } else if url.contains("/stream/stat") {
                    json!({ "file_stats": [{ "id": 0, "path": "film.mkv", "length": 4_000_000_000u64 }] })
                } else if r.method().as_str() == "POST" && url == "/torrents"
                    && serde_json::from_str::<Value>(&body).ok().is_some_and(|v| v["action"] == "list") {
                    json!([{ "hash": h.as_str(), "title": "Film.2020.1080p.mkv", "stat": 3, "loaded_size": 3_000_000_000u64,
                        "torrent_size": 4_000_000_000u64, "download_speed": 1_250_000.0, "active_peers": 4, "total_peers": 20,
                        "file_stats": [{ "id": 0, "path": "film.mkv", "length": 4_000_000_000u64, "bytes_completed": 1_000u64 }] }])
                } else {
                    let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
                    continue;
                };
                let _ = r.respond(tiny_http::Response::from_string(answer.to_string()));
            }
        });
        let dir = temp_dir("torrserver-short");
        let cfg = crate::Config { torrserver_url: base.clone(), ..Default::default() };
        let services = std::sync::Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let search = Search::new(cfg, services);
        let link = format!("{base}/film.torrent");
        let q = HashMap::from([("link".to_string(), link.clone()), ("name".to_string(), "Film.2020.1080p.mkv".to_string())]);
        let to = search.play(&q, "127.0.0.1").expect("TorrServer opens the .torrent");
        assert!(to.contains("/stream/"), "{to}");
        assert_eq!(fetched.load(Ordering::Relaxed), 0, "playing does not fetch the .torrent before Stream info asks");
        let v = search.torrent_stats(&link, 0, 0, "shortkey12");
        assert_eq!((v["found"].as_bool(), v["source"].as_str()), (Some(true), Some("torrserver")), "a short key hash finds the real hash in the .torrent: {v}");
        assert_eq!((v["name"].as_str(), v["have"].as_u64(), v["size"].as_u64()), (Some("Film.2020.1080p.mkv"), Some(3_000_000_000), Some(4_000_000_000)));
        assert_eq!(fetched.load(Ordering::Relaxed), 1, "Stream info fetched the .torrent once for its real hash");
        let again = search.torrent_stats(&link, 0, 0, "shortkey12");
        assert_eq!(again["found"].as_bool(), Some(true));
        assert_eq!(fetched.load(Ordering::Relaxed), 1, "the real hash is remembered between asks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torrents_figures_are_asked_by_the_hash_its_link_opened_as() {
        let mut info = b"d6:lengthi4000e4:name4:file12:piece lengthi16384e6:pieces20:".to_vec();
        info.extend(std::iter::repeat_n(0u8, 20));
        info.push(b'e');
        let torrent = [b"d4:info".as_slice(), &info, b"e"].concat();
        use sha1::{Digest, Sha1};
        let hash: String = Sha1::digest(&info).iter().map(|b| format!("{b:02x}")).collect();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/film.torrent", server.server_addr());
        let bytes = torrent;
        std::thread::spawn(move || for r in server.incoming_requests() {
            let _ = r.respond(tiny_http::Response::from_data(bytes.clone()));
        });
        let dir = temp_dir("engine");
        let cfg = crate::Config { torrserver_url: "http://127.0.0.1:1".into(), ..Default::default() };
        let services = std::sync::Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let mut search = Search::new(cfg, services);
        search.engine = Some(crate::torrents::Engine::new(dir.join("torrents"), 0));
        let engine = search.engine.as_ref().unwrap();
        assert!(engine.files(&url).is_ok(), "the .torrent opens");
        assert_eq!(engine.hash(&url).as_deref(), Some(hash.as_str()), "the engine remembers what its link opened as");
        let v = search.torrent_stats(&url, 0, 0, "shortkey12");
        assert_eq!((v["found"].as_bool(), v["source"].as_str()), (Some(true), Some("engine")), "a short key hash does not hide the figures");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

