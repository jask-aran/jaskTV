//! Sources: every copy of one TMDB title (a film, or one episode of a show) that can be played or saved, whatever
//! it comes from, in one list every client draws the same way:
//!
//!  - "server": your own files on this PC (the library folders, and what the server has saved).
//!  - "jellyfin", "emby", "silo", "plex": the same, from a media server zedTV is connected to.
//!  - "playlist": the provider copies in the account's playlists.
//!  - "addon": the streams of the user's Stremio add-ons (addons.rs).
//!  - "torrent": Prowlarr's releases, played and fetched through this PC's TorrServer.
//!
//! Each says what it is (version from the provider's tags, picture, HDR, size, seeders, and the probe when one has
//! been read), where it comes from, and what can be done with it: `stream`, `device` (download to the asking device,
//! through GET /api/direct?k=, which redirects to the file), `server` (POST /api/save: the server fetches it into
//! its library, and then it plays from there on every device). `home` marks a source only reachable through this
//! PC (your files and torrents): a phone away from home can't use it unless it reaches the server some other way.
//!
//!  - GET  /api/sources/<movie|show>/<tmdb>[?s=&e=][&addons=1][&torrents=1]: the list; `addons=1` also asks the add-ons
//!    (kept 10 minutes) and `torrents=1` also searches Prowlarr
//!    (seconds the first time, kept 15 minutes), so a client asks twice: at once without, then with.
//!  - GET  /api/show-sources/<tmdb>: show-wide source summaries (own files per origin, one per playlist series
//!    copy; each carries a stable `id` — "server", "jellyfin", "emby", "silo", "plex", "pl:<uid>:<series>") and per-episode availability
//!    across them, from cached provider lists (no provider requests).
//!  - GET  /api/show-season-sources/<tmdb>/<season>[?source=<id>&sizes=1]: one season's episodes and, per source
//!    owning files this season, its files with sizes for a space estimate; `sizes=1` with a matching `source`
//!    fetches that playlist copy's missing exact sizes (at most 32 keys).
//!  - POST /api/save {"key", "tmdb", "show", "season", "episode"}: downloads a source into the server's library
//!    (own/media-server files included: a local path is fetched back through /api/direct).
//!  - POST /api/save-batch {"items":[…]}: saves each item (at most 100), reporting queued ids and per-item errors.
//!  - GET  /api/saves: what the server is downloading and has saved, with progress, speed and failures.
//!  - POST /api/saves/<id>/remove: cancels or deletes one.
//!  - POST /api/saves/<id>/retry: requeues a failed download.

use super::*;
use super::debrid::{Debrid, Play, Service, TorrentRef};
use super::ext_titles::ExtTitles;
use crate::search::Named;
use jasktv_engine::release::Release;
use std::collections::BTreeMap;

/// A cached per-key fact (`probes`, `sizes`) a Sources page reads under one lock. `Clone` is counted in tests: copying
/// the whole map would touch every file ever probed or measured for a page about one title.
pub(super) struct KeptMap<T>(HashMap<String, T>);

impl<T> Default for KeptMap<T> {
    fn default() -> Self { Self(HashMap::new()) }
}

impl<T> std::ops::Deref for KeptMap<T> {
    type Target = HashMap<String, T>;
    fn deref(&self) -> &Self::Target { &self.0 }
}

impl<T> std::ops::DerefMut for KeptMap<T> {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.0 }
}

impl<T> KeptMap<T> {
    pub(super) fn map(&self) -> &HashMap<String, T> { &self.0 }
}

impl<T: Clone> Clone for KeptMap<T> {
    fn clone(&self) -> Self {
        #[cfg(test)]
        KEPT_CLONES.with(|c| c.set(c.get() + self.0.len()));
        Self(self.0.clone())
    }
}

#[cfg(test)]
thread_local! { static KEPT_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
fn count_kept_clones(reset: bool) -> usize {
    KEPT_CLONES.with(|c| if reset { c.replace(0) } else { c.get() })
}
#[cfg(test)]
thread_local! { static AWAY_HOMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
thread_local! { static SOURCE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// A title's details without asking TMDB when it came from an add-on or an import: its stored metadata first.
fn about_title(core: &Core, titles: &ExtTitles, show: bool, tmdb: i64) -> Option<Value> {
    titles.details(show, tmdb).or_else(|| details(core, show, tmdb))
}

/// A bare info hash that a debrid service can be asked about: 40 hex letters, in either case.
fn info_hash(hash: &str) -> bool {
    hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// How long an opened debrid link is shared with the play that follows the play probe.
const TORRENT_LINK_KEPT: Duration = Duration::from_secs(30);
const TORRENT_LINKS_MOST: usize = 16;

/// Why the last play of a torrent fell back from its debrid service, by media key, only for a short while.
const NOTE_KEPT: Duration = Duration::from_secs(600);
const NOTES_MOST: usize = 200;
static TORRENT_NOTES: std::sync::LazyLock<Mutex<HashMap<String, (String, Instant)>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn remember_note(key: &str, note: String) {
    let mut all = TORRENT_NOTES.lock().unwrap();
    all.retain(|_, (_, at)| at.elapsed() < NOTE_KEPT);
    if all.len() >= NOTES_MOST {
        if let Some(oldest) = all.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone()) {
            all.remove(&oldest);
        }
    }
    all.insert(key.to_string(), (note, Instant::now()));
}

fn forget_note(key: &str) {
    TORRENT_NOTES.lock().unwrap().remove(key);
}

/// The note a torrent's last play left when a debrid service was tried and the usual engine took over.
pub(super) fn torrent_note(key: &str) -> Option<String> {
    let mut all = TORRENT_NOTES.lock().unwrap();
    let fresh = all.get(key).filter(|(_, at)| at.elapsed() < NOTE_KEPT).map(|(n, _)| n.clone());
    if fresh.is_none() {
        all.remove(key);
    }
    fresh
}

impl Debrid {
    /// The active service's instant answers for these torrents, by each ref's own hash; nothing for Real-Debrid.
    pub(super) fn instant_map(&self, core: &Core, refs: &[TorrentRef]) -> HashMap<String, Service> {
        self.check(core, refs)
    }
}

/// Why a copy further down the list is the one recommended: the line to home is too slow for the first.
const AWAY_SLOW_REASON: &str = "Your line to home is too slow for the first copy; this one fits";

/// Where the library fetches a copy from, as it is kept on disk. Your own copies come through core's /api/direct,
/// whatever they are: named without core's token, which `Library::own_token` adds when it fetches.
pub(super) fn saved_address(key: &str, source: String, core: &str) -> String {
    // An add-on's link stops working after a while, so core asks for a new one each time.
    if key.starts_with("own:") || addons::opens_for_play_only(key) {
        format!("{core}/api/direct?k={}", crate::search::enc(key))
    } else {
        source
    }
}

/// One discovered torrent a debrid cache check is asked about, owned so no list lock is held over the request.
struct WantedTorrent {
    hash: String,
    magnet: String,
    file: String,
    size: Option<u64>,
}

/// A torrent that was found or opened, by its key ("tor|<title>|<hash>", addons.rs).
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Torrent {
    pub link: String,
    pub name: String,
    /// What it's known by, or made of its name where its site gives only a file.
    pub hash: String,
    pub from: String,
    pub size: Option<u64>,
    /// When it was opened, in milliseconds.
    pub at: i64,
}

const OPENED: &str = "torrents-opened.json";
const OPENED_KEPT: usize = 300;

pub(super) fn opened_torrents(dir: &std::path::Path) -> HashMap<String, Torrent> {
    std::fs::read(dir.join(OPENED)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_opened(core: &Core, all: &HashMap<String, Torrent>) {
    let file = core.api.dir.join(OPENED);
    let tmp = file.with_extension("json.tmp");
    if serde_json::to_vec(all).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
        if let Err(e) = std::fs::rename(&tmp, &file) { eprintln!("torrents: not kept for the next start: {e}"); }
    }
}

/// The key a title's torrent has: the one it was opened by, if it was, so that what is known of that goes with it.
fn torrent_key(opened: &HashMap<String, Torrent>, title: &addons::Key) -> String {
    let own = title.text();
    if opened.contains_key(&own) { return own; }
    let same = |k: &String| addons::Key::parse(k).is_some_and(|k| (k.show, k.tmdb, k.at) == (title.show, title.tmdb, title.at));
    opened.iter().find(|(k, t)| t.hash == title.pick && same(k)).map_or(own, |(k, _)| k.clone())
}

/// "4K HDR" etc. from a release or file name, with its rank for sorting (4 = 4K … 1 = SD).
pub(super) fn picture(name: &str) -> (u8, String) {
    let r = Release {
        name: name.to_string(),
        indexer: String::new(),
        size: 0,
        seeders: 0,
        hash: String::new(),
        link: String::new(),
    };
    (r.resolution(), r.label())
}

pub(super) fn rank_quality(q: i32) -> u8 {
    match q {
        q if q >= 400 => 4,
        q if q >= 300 => 3,
        q if q >= 200 => 2,
        q if q > 0 => 1,
        _ => 0,
    }
}

/// An episode's position: the most recent meaningful one across its copies (TitlePage::merged's rule:
/// a meaningful position beats none, and a newer `t` beats an older one).
fn prefer_position(slot: &mut Option<Value>, cand: Option<&Value>) {
    if let Some(p) = cand.filter(|p| meaningful(p)) {
        if slot
            .as_ref()
            .is_none_or(|cur| p["t"].as_i64().unwrap_or(0) > cur["t"].as_i64().unwrap_or(0))
        {
            *slot = Some(p.clone());
        }
    }
}

/// A playlist file's size: the remembered exact size, else the probe's stated size, else an estimate
/// from bitrate (bits/s) × duration (s) / 8, else 0. The bool marks the estimate.
fn playlist_file_size(
    cached: &HashMap<String, u64>,
    key: &str,
    probe: Option<&Value>,
) -> (u64, bool) {
    if let Some(n) = cached.get(key) {
        return (*n, false);
    }
    let p = probe.filter(|p| p.is_object());
    if let Some(n) = p.and_then(|p| p["size"].as_f64()).filter(|n| *n > 0.0) {
        return (n as u64, false);
    }
    match (
        p.and_then(|p| p["bitrate"].as_f64()),
        p.and_then(|p| p["duration"].as_f64()),
    ) {
        (Some(b), Some(d)) if b > 0.0 && d > 0.0 => ((b * d / 8.0) as u64, true),
        _ => (0, false),
    }
}

#[cfg(test)]
thread_local! { static ORIGIN_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// The server kind an owned file id belongs to, or None for a file of this device's own folders.
fn server_origin(id: &str) -> Option<(&'static str, &'static str)> {
    #[cfg(test)]
    ORIGIN_CHECKS.with(|c| c.set(c.get() + 1));
    super::media_servers::Kind::ALL.into_iter().find(|k| id.starts_with(k.prefix())).map(|k| (k.origin(), k.label()))
}

/// Own-file origins in display order: this device's files first, then each media-server kind.
fn own_origins() -> Vec<(&'static str, &'static str)> {
    let mut out = vec![("server", "Your server")];
    out.extend(super::media_servers::Kind::ALL.into_iter().map(|k| (k.origin(), k.label())));
    out
}

impl Api {
    pub(super) fn sources(
        &self,
        core: &Core,
        ix: &Index,
        show: bool,
        tmdb: i64,
        at: Option<(i64, i64)>,
        torrents: bool,
        addons: bool,
        policy: SourcePolicy,
        debrid: &Debrid,
        titles: &ExtTitles,
    ) -> Value {
        self.sources_run(core, ix, show, tmdb, at, torrents, addons, policy, titles, |core, want| {
            let refs: Vec<TorrentRef> = want
                .iter()
                .map(|r| TorrentRef { hash: &r.hash, magnet: &r.magnet, file: &r.file, size: r.size })
                .collect();
            debrid.instant_map(core, &refs)
        })
    }

    /// The source list itself; `instant` is the debrid cache check, passed in so tests can answer without a provider.
    #[allow(clippy::too_many_arguments)]
    fn sources_run(
        &self,
        core: &Core,
        ix: &Index,
        show: bool,
        tmdb: i64,
        at: Option<(i64, i64)>,
        torrents: bool,
        addons: bool,
        policy: SourcePolicy,
        titles: &ExtTitles,
        instant: impl FnOnce(&Core, &[WantedTorrent]) -> HashMap<String, Service>,
    ) -> Value {
        #[cfg(test)]
        SOURCE_SCANS.with(|c| c.set(c.get() + 1));
        let positions = self.positions(core);
        self.recall(ix, show, tmdb);
        let policy = policy.of(ix, show, tmdb);
        let mut out: Vec<Value> = Vec::new();
        let row = |key: &str,
                   origin: &str,
                   from: String,
                   version: String,
                   res: u8,
                   size: Option<u64>| {
            let probe = self.probes.lock().unwrap().get(key).cloned();
            json!({ "key": key, "origin": origin, "from": from, "version": version, "res": res, "size": size,
                "position": positions.get(key), "probe": probe, "instant": null,
                "stream": true, "device": true, "server": origin != "server", "home": origin != "playlist" })
        };
        let matches = |s: Option<i64>, e: Option<i64>| {
            at.is_none_or(|(ws, we)| s == Some(ws) && e == Some(we))
        };

        // Your files.
        {
            // On this device itself, or on its media server.
            let near = downloads::Whose::new(core);
            for f in media_files(core) {
                if f.tmdb != Some(tmdb) || (f.kind == "episode") != show {
                    continue;
                }
                if !matches(f.season.map(i64::from), f.episode.map(i64::from)) {
                    continue;
                }
                let name = f.path.rsplit(['\\', '/']).next().unwrap_or("").to_string();
                let (res, label) = picture(&name);
                let server = server_origin(&f.id);
                let mut r = row(
                    &format!("own:{}", f.id),
                    server.map_or("server", |s| s.0),
                    server.map_or_else(|| "Your server".to_string(), |s| s.1.to_string()),
                    if label.is_empty() {
                        "Your file".into()
                    } else {
                        label
                    },
                    res,
                    Some(f.size),
                );
                if server.is_some() {
                    r["server"] = json!(core.link.in_app());
                } else {
                    // Which copies are here is known by their path; what is at the server needn't be sent there.
                    let (on, here) = near.of(&f.id);
                    (r["on"], r["here"], r["device"]) = (json!(on), json!(here), json!(!here));
                    if here { r["path"] = json!(f.path); }
                }
                r["file"] = json!(name);
                r["container"] = json!(name.rsplit('.').next().unwrap_or("").to_uppercase());
                out.push(r);
            }
        }

        // The playlists' copies.
        if !show {
            {
                let mut cs = ix.films(tmdb);
                {
                    let probes = self.probes.lock().unwrap();
                    cs.sort_by_key(|c| {
                        let key = format!("movie|{}|{}", ix.logins[c.login].uid, c.stream);
                        (
                            policy.rank(&c.name, c.quality as i64, probes.get(&key)),
                            -c.added,
                        )
                    });
                }
                for c in cs {
                    let l = &ix.logins[c.login];
                    let key = format!("movie|{}|{}", l.uid, c.stream);
                    let mut r = row(
                        &key,
                        "playlist",
                        l.name.clone(),
                        version_label(&c.name, quality_label(c.quality)).0,
                        rank_quality(c.quality),
                        None,
                    );
                    r["file"] = json!(c.name);
                    r["quality"] = json!(c.quality);
                    r["container"] = json!(c.ext.to_uppercase());
                    r["added"] = json!(c.added);
                    out.push(r);
                }
            }
        } else if let Some((s, e)) = at {
            // Every playlist that has the show, best first (each a series of its own on the provider).
            let mut copies = ix.shows(tmdb);
            copies.sort_by_cached_key(|c| {
                let name = ix.show_of(c.login, &c.series).map_or(String::new(), |s| s.1);
                (policy.rank(&name, c.quality as i64, None), -c.added)
            });
            for (batch_index, batch) in copies.chunks(4).enumerate() {
                let versions = std::thread::scope(|scope| {
                    let jobs: Vec<_> = batch
                        .iter()
                        .map(|c| {
                            let positions = &positions;
                            scope.spawn(move || {
                                let episodes = if torrents || batch_index == 0 {
                                    self.provider_episodes(core, ix, c.login, &c.series, &positions)
                                } else {
                                    self.provider_episodes_cached(
                                        ix, c.login, &c.series, &positions,
                                    )
                                };
                                (c, episodes)
                            })
                        })
                        .collect();
                    jobs.into_iter()
                        .filter_map(|job| job.join().ok())
                        .collect::<Vec<_>>()
                });
                for (c, episodes) in versions {
                    let l = &ix.logins[c.login];
                    let name = ix.show_of(c.login, &c.series).map_or(String::new(), |s| s.1);
                    for ep in episodes {
                        if ep["season"].as_i64() != Some(s) || ep["episode"].as_i64() != Some(e) {
                            continue;
                        }
                        let key = ep["mediaKey"].as_str().unwrap_or("");
                        let mut r = row(
                            key,
                            "playlist",
                            l.name.clone(),
                            version_label(&name, quality_label(c.quality)).0,
                            rank_quality(c.quality),
                            None,
                        );
                        r["file"] = json!(name);
                        r["quality"] = json!(c.quality);
                        if r["probe"].is_null() && ep["probe"].is_object() {
                            r["probe"] = ep["probe"].clone();
                        }
                        r["added"] = ep["added"].clone();
                        out.push(r);
                    }
                }
            }
        }

        // The playlists' file sizes, with the torrents (a request to the provider each, together, kept).
        if torrents {
            let missing: Vec<String> = {
                let sizes = self.sizes.lock().unwrap();
                out.iter()
                    .filter(|r| r["origin"] == "playlist" && r["size"].is_null())
                    .filter_map(|r| r["key"].as_str().map(String::from))
                    .filter(|k| !sizes.contains_key(k))
                    .take(32)
                    .collect()
            };
            self.measure(core, ix, missing);
        }
        {
            let sizes = self.sizes.lock().unwrap();
            for r in out.iter_mut().filter(|r| r["size"].is_null()) {
                if let Some(n) = r["key"].as_str().and_then(|k| sizes.get(k)) {
                    r["size"] = json!(n);
                }
            }
        }

        // What the add-ons have, asked for separately: some take seconds to answer.
        let pref = pref_value(core, show, tmdb, at);
        let found = self.addons.find(core, show, tmdb, at, addons || torrents);
        let asked = if !self.addons.may_have(core, show, tmdb) { "off" } else if found.whole { "done" } else { "not asked" };
        let largest = addons::largest(core, show);
        let mut only_torrents: Vec<&str> = Vec::new();
        for (a, streams) in &found.streams {
            let key_of = |s: &addons::Stream| addons::Key { addon: a.id.clone(), show, tmdb, at, pick: s.pick.clone() }.text();
            let used = |s: &addons::Stream| { let key = key_of(s); positions.contains_key(&key) || pref.as_deref().is_some_and(|p| pref_matches(p, &key)) };
            for s in addons::shown(streams.iter().filter(|s| s.plays()), used) {
                let key = key_of(s);
                let mut r = row(&key, "addon", a.name.clone(), s.version.clone(), rank_quality(s.quality), s.size);
                r["file"] = json!(s.file);
                r["quality"] = json!(s.quality);
                r["seeders"] = json!(s.seeders);
                r["waiting"] = json!(s.waiting);
                r["did"] = json!(self.addons.did(&key).map(|d| d.word()));
                r["over"] = json!(addons::over(s, largest));
                r["container"] = json!(s.file.rsplit_once('.').map(|(_, e)| e.to_uppercase()).filter(|e| (2..=4).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_alphanumeric())));
                if s.unsaved {
                    r["server"] = json!(false);
                    r["device"] = json!(false);
                }
                r["home"] = json!(false);
                out.push(r);
            }
            // A bare torrent plays through this machine's TorrServer, as Prowlarr's do.
            let bare = addons::shown(streams.iter().filter(|s| s.magnet.is_some()), |_| false);
            if core.search.can_play() {
                let (mut known, opened) = (self.torrents.lock().unwrap(), self.opened_torrents.lock().unwrap());
                for s in bare {
                    let key = torrent_key(&opened, &addons::Key::of_torrent(show, tmdb, at, &s.hash));
                    if out.iter().any(|r| r["key"] == key.as_str()) {
                        continue;
                    }
                    known.insert(key.clone(), Torrent { link: s.magnet.clone().unwrap_or_default(), name: s.file.clone(), hash: s.hash.clone(), from: a.name.clone(), size: s.size, at: 0 });
                    let mut r = row(&key, "torrent", a.name.clone(), s.version.clone(), rank_quality(s.quality), s.size);
                    r["file"] = json!(s.file);
                    r["hash"] = json!(s.hash);
                    r["seeders"] = json!(s.seeders);
                    out.push(r);
                }
            } else if !bare.is_empty() && streams.iter().all(|s| !s.plays()) {
                only_torrents.push(&a.name);
            }
        }

        // Prowlarr's torrents, asked for separately: the search takes seconds.
        let mut searched = "off";
        if core.search.can_search() {
            searched = "not asked";
            if torrents {
                searched = "done";
                let about = about_title(core, titles, show, tmdb);
                let named = about.as_ref().and_then(Named::from_details);
                let imdb = about.as_ref().and_then(|d| d["imdb"].as_str().map(String::from));
                if let Some(imdb) = imdb {
                    let (s, e) = at
                        .map(|(s, e)| (s.max(0) as u32, e.max(0) as u32))
                        .unwrap_or((0, 0));
                    let found =
                        core.search
                            .releases(if show { "series" } else { "movie" }, &imdb, s, e, named);
                    let (mut known, opened) = (self.torrents.lock().unwrap(), self.opened_torrents.lock().unwrap());
                    if known.len() > 4000 {
                        known.clear();
                    }
                    for t in &found {
                        let id = if t.hash.is_empty() {
                            addons::short(&t.name)
                        } else {
                            t.hash.clone()
                        };
                        let key = torrent_key(&opened, &addons::Key::of_torrent(show, tmdb, at, &id));
                        known.insert(
                            key.clone(),
                            Torrent {
                                link: t.link.clone(),
                                name: t.name.clone(),
                                hash: id.clone(),
                                from: t.indexer.clone(),
                                size: (t.size > 0).then_some(t.size),
                                at: 0,
                            },
                        );
                        // An add-on had it too.
                        if out.iter().any(|r| r["key"] == key.as_str()) {
                            continue;
                        }
                        let (res, label) = picture(&t.name);
                        let mut r = row(
                            &key,
                            "torrent",
                            t.indexer.clone(),
                            label,
                            res,
                            (t.size > 0).then_some(t.size),
                        );
                        r["file"] = json!(t.name);
                        r["hash"] = json!(id);
                        r["seeders"] = json!(t.seeders);
                        r["pack"] =
                            json!(s > 0 && !jasktv_engine::release::is_episode_file(&t.name, s, e));
                        out.push(r);
                    }
                }
            }
        }

        // Torrents you were in the middle of, or set: there without a search, as any other source is.
        if core.search.can_play() {
            let opened = self.opened_torrents.lock().unwrap();
            for key in positions.keys().map(String::as_str).chain(pref.as_deref()) {
                let Some(k) = addons::Key::parse(key).filter(|k| k.torrent() && (k.show, k.tmdb, k.at) == (show, tmdb, at)) else { continue };
                let t = opened.get(key).cloned().unwrap_or_else(|| Torrent { hash: k.hash().0.into(), ..Default::default() });
                if out.iter().any(|r| r["key"] == key || r["hash"] == t.hash.as_str()) { continue; }
                let (res, label) = picture(&t.name);
                let mut r = row(key, "torrent", t.from.clone(), if t.name.is_empty() { "Torrent".into() } else { label }, res, t.size);
                (r["file"], r["hash"]) = (json!(t.name), json!(t.hash));
                out.push(r);
            }
        }

        // What the server is saving of this title.
        let saving: Vec<Value> = core
            .library
            .as_ref()
            .map(|l| l.list()["items"].as_array().cloned().unwrap_or_default())
            .unwrap_or_default()
            .into_iter()
            .filter(|i| {
                i["tmdb"].as_i64() == Some(tmdb)
                    && i["state"] != "done"
                    && at.is_none_or(|(s, e)| {
                        i["season"].as_i64() == Some(s) && i["episode"].as_i64() == Some(e)
                    })
            })
            .collect();
        for r in &mut out {
            let name = r["file"].as_str().unwrap_or("");
            let hint = r["quality"].as_i64().unwrap_or(0);
            let height = source_policy::resolution(name, hint, r.get("probe"));
            r["resolution"] = json!(height);
            r["verified"] = json!(
                r["probe"]["metadataOrigin"] != "provider"
                    && (r["probe"]["width"].as_i64().is_some()
                        || r["probe"]["height"].as_i64().is_some())
            );
        }
        if (torrents || addons) && out.iter().any(|r| r["origin"] == "torrent") {
            torrent_health::count(&mut out);
            let minutes = about_title(core, titles, show, tmdb).and_then(|d| d["runtime"].as_f64()).filter(|m| *m > 4.0);
            let seconds = minutes.unwrap_or(if show { 45.0 } else { 110.0 }) * 60.0;
            let failed = self.failed_torrents.lock().unwrap().clone();
            torrent_health::judge(&mut out, Some(seconds), &failed, &|r| { let (lang, tier, distance, ..) = policy.rank_row(r); (lang, tier, distance) });
        }
        // A line to home known to be too slow for the first home copy picks the first copy that fits it.
        // Without a measured away line nothing here runs: most requests have no slow line to decide for.
        let away_fit = match measured_home(core) {
            Some((away_bps, ids)) => {
                let seconds = out
                    .iter()
                    .find_map(|r| r["probe"]["duration"].as_f64().filter(|d| *d > 0.0))
                    .or_else(|| {
                        titles
                            .details(show, tmdb)
                            .or_else(|| details_here(core, show, tmdb).then(|| details(core, show, tmdb)).flatten())
                            .and_then(|d| d["runtime"].as_f64())
                            .filter(|m| *m > 0.0)
                            .map(|m| m * 60.0)
                    });
                let mut home: Vec<usize> = out.iter().enumerate().filter(|(_, r)| {
                    r["home"] == true && r["key"].as_str().and_then(|k| k.strip_prefix("own:")).is_some_and(|id| ids.contains(id))
                }).map(|(i, _)| {
                    #[cfg(test)]
                    AWAY_HOMES.with(|c| c.set(c.get() + 1));
                    i
                }).collect();
                home.sort_by_key(|i| {
                    let r = &out[*i];
                    (torrent_health::place(r), policy.rank_row(r), -r["seeders"].as_i64().unwrap_or(0))
                });
                crate::away::choice(home.iter().map(|i| &out[*i]), Some(away_bps), seconds)
                    .and_then(|n| home.get(n))
                    .and_then(|i| out[*i]["key"].as_str())
                    .map(str::to_owned)
            }
            None => None,
        };
        if let Some(key) = &away_fit {
            if let Some(r) = out.iter_mut().find(|r| r["key"].as_str() == Some(key.as_str())) {
                r["reason"] = json!(AWAY_SLOW_REASON);
            }
        }
        // Recommended is the copy Play would actually pick for this episode: the user's set
        // source if there is one, else the home copy that fits a slow line, else the one
        // carrying the most recent meaningful position (the resume copy, finished or not:
        // finished positions are meaningful, and the copy an episode was last played on is
        // still the one its tile and Play use), else the policy's best. A fresh rank-only pick
        // here is how the badge ended up on a 1080p copy while the title page's Play resumed
        // the 4K one.
        let preferred = pref.as_ref().and_then(|p| {
            out.iter()
                .find(|r| pref_matches(p, r["key"].as_str().unwrap_or("")))
                .and_then(|r| r["key"].as_str())
                .map(str::to_owned)
        });
        let resumed = out
            .iter()
            .filter(|r| {
                meaningful(&r["position"])
                    && (show || !finished(&r["position"]))
            })
            .max_by_key(|r| r["position"]["t"].as_i64().unwrap_or(0))
            .and_then(|r| r["key"].as_str())
            .map(str::to_owned);
        let recommended = preferred.clone().or_else(|| away_fit.clone()).or(resumed).or_else(|| {
            // Play takes an add-on's only when nothing else has the title: its page doesn't ask them.
            let others = out.iter().any(|r| r["origin"] != "torrent" && r["origin"] != "addon");
            out.iter()
                .filter(|r| r["origin"] != "torrent" && !(others && r["origin"] == "addon"))
                .min_by_key(|r| policy.rank_row(r))
                // With nothing else, the torrent most likely to stream.
                .or_else(|| out.iter().find(|r| r["pick"] == true))
                .and_then(|r| r["key"].as_str())
                .map(str::to_owned)
        });
        for r in &mut out {
            r["recommended"] = json!(recommended.as_deref().is_some_and(|k| r["key"] == k));
            r["preferred"] = json!(preferred.as_deref().is_some_and(|k| r["key"] == k));
        }
        // Debrid: every torrent found, add-on magnets and Prowlarr alike, checked together once the whole list is known.
        // Nothing is kept locked over the provider's answer, and letting a check fail only leaves all of them unknown.
        let mut want: Vec<WantedTorrent> = Vec::new();
        let mut ref_rows: Vec<(usize, String)> = Vec::new();
        for (i, r) in out.iter().enumerate() {
            if r["origin"] != "torrent" {
                continue;
            }
            let Some(raw) = r["hash"].as_str() else { continue };
            let hash = raw.trim();
            if !info_hash(hash) {
                continue;
            }
            let key = r["key"].as_str().unwrap_or("");
            let known = self.known_torrent(key, hash);
            let magnet = known
                .as_ref()
                .map(|t| t.link.trim())
                .filter(|l| l.starts_with("magnet:"))
                .unwrap_or("")
                .to_string();
            let file = r["file"]
                .as_str()
                .filter(|f| !f.is_empty())
                .map(str::to_string)
                .or_else(|| known.as_ref().map(|t| t.name.clone()))
                .unwrap_or_default();
            let size = r["size"].as_u64().or_else(|| known.as_ref().and_then(|t| t.size));
            ref_rows.push((i, hash.to_string()));
            want.push(WantedTorrent { hash: hash.to_string(), magnet, file, size });
        }
        let hits = if torrents && !want.is_empty() { instant(core, &want) } else { HashMap::new() };
        for (i, hash) in ref_rows {
            if let Some(service) = hits.get(&hash) {
                out[i]["instant"] = json!(service.name());
            }
        }
        let lead = away_fit.as_deref();
        out.sort_by_key(|r| {
            let torrent = r["origin"] == "torrent";
            (
                lead.is_some_and(|k| r["key"] != k),
                match r["origin"].as_str() {
                    Some("server" | "jellyfin" | "emby" | "silo" | "plex") => 0,
                    Some("playlist") => 1,
                    Some("addon") => 2,
                    _ => 3,
                },
                // Inside the torrent group only: what the active service already holds comes first.
                i64::from(torrent && r["instant"].is_null()),
                torrent_health::place(r),
                policy.rank_row(r),
                -r["seeders"].as_i64().unwrap_or(0),
            )
        });
        json!({ "sources": out, "torrents": searched, "saving": saving, "targetHeight": policy.height,
            "addons": asked, "silentAddons": found.silent, "torrentAddons": only_torrents })
    }

    /// GET /api/show-sources/<tmdb>: show-wide source summaries plus per-episode availability across own files
    /// and playlist series copies (torrents excluded, so counts match /api/sources rows). Cached provider
    /// episode lists only: a copy never opened through its title page yet reports no episodes.
    pub(super) fn show_sources(&self, core: &Core, ix: &Index, tmdb: i64) -> Value {
        use std::collections::{BTreeMap, BTreeSet};
        #[derive(Default)]
        struct Ep {
            name: Option<String>,
            still: Option<String>,
            overview: Option<String>,
            origins: BTreeMap<&'static str, usize>,
            playlist: usize,
            best: i64,
            position: Option<Value>,
            cands: Vec<Cand>,
        }
        // One copy of an episode that could be downloaded: the fields the quick-download button shows,
        // a /api/sources-shaped row for rank_row, and its position for the resumed-copy rule.
        struct Cand {
            key: String,
            origin: &'static str,
            from: String,
            version: String,
            resolution: i64,
            size: u64,
            estimated: bool,
            episode_title: Option<String>,
            row: Value,
            position: Option<Value>,
        }
        let positions = self.positions(core);
        self.recall(ix, true, tmdb);
        let policy = SourcePolicy::default().of(ix, true, tmdb);
        // Specials (season 0) last, then season, then episode: BTreeMap key order is the output order.
        let mut eps: BTreeMap<(bool, i64, i64), Ep> = BTreeMap::new();
        let take = |slot: &mut Option<String>, v: Option<String>| {
            if slot.is_none() {
                *slot = v.filter(|t| !t.is_empty());
            }
        };
        let rank_of = |h: i64| {
            if h >= 2160 {
                4
            } else if h >= 1080 {
                3
            } else if h >= 720 {
                2
            } else if h > 0 {
                1
            } else {
                0
            }
        };
        let mut summaries: Vec<Value> = Vec::new();

        // Your files: one summary per origin, server first, with each file counted in its episode.
        let own: Vec<_> = media_files(core)
            .into_iter()
            .filter(|f| f.tmdb == Some(tmdb) && f.kind == "episode")
            .collect();
        let origins = own_origins();
        let mut grouped: BTreeMap<&'static str, Vec<&crate::media::MediaFile>> = origins.iter().map(|&(o, _)| (o, Vec::new())).collect();
        for f in &own {
            let origin = server_origin(&f.id).map_or("server", |s| s.0);
            if let Some(files) = grouped.get_mut(origin) { files.push(f); }
        }
        for (origin, from) in origins {
            let files = grouped.remove(&origin).unwrap_or_default();
            if files.is_empty() {
                continue;
            }
            let mut seen: BTreeSet<(i64, i64)> = BTreeSet::new();
            let mut resolution = 0i64;
            let mut labels: Vec<String> = Vec::new();
            for f in &files {
                let name = f.path.rsplit(['\\', '/']).next().unwrap_or("");
                let (_, label) = picture(name);
                let version = if label.is_empty() {
                    "Your file".to_string()
                } else {
                    label.clone()
                };
                if !label.is_empty() && !labels.contains(&label) {
                    labels.push(label);
                }
                let probe = match (f.video_width, f.video_height) {
                    (Some(w), Some(h)) if w > 0 && h > 0 => {
                        Some(json!({ "width": w, "height": h }))
                    }
                    _ => None,
                };
                let res = source_policy::resolution(name, 0, probe.as_ref());
                resolution = resolution.max(res);
                if let (Some(s), Some(e)) = (f.season, f.episode) {
                    seen.insert((s as i64, e as i64));
                    let ep = eps.entry((s == 0, s as i64, e as i64)).or_default();
                    *ep.origins.entry(origin).or_default() += 1;
                    ep.best = ep.best.max(res);
                    take(&mut ep.name, f.ep_title.clone());
                    take(&mut ep.still, f.still.clone());
                    take(&mut ep.overview, f.ep_overview.clone());
                    let key = format!("own:{}", f.id);
                    prefer_position(&mut ep.position, positions.get(&key));
                    let probe = self.probes.lock().unwrap().get(&key).cloned();
                    ep.cands.push(Cand { key: key.clone(), origin, from: from.to_string(),
                        version, resolution: res, size: f.size, estimated: false,
                        episode_title: f.ep_title.clone().filter(|t| !t.is_empty()),
                        row: json!({ "key": key, "origin": origin, "quality": 0, "probe": probe, "file": name, "added": f.added, "position": positions.get(&key) }),
                        position: positions.get(&key).cloned() });
                }
            }
            let mut seasons: Vec<i64> = seen.iter().map(|(s, _)| *s).collect();
            seasons.dedup();
            let version = if labels.len() == 1 {
                labels[0].clone()
            } else if files.len() == 1 {
                "1 file".into()
            } else {
                format!("{} files", files.len())
            };
            summaries.push(json!({ "id": origin, "origin": origin, "from": from,
                "version": version, "quality": rank_of(resolution), "resolution": resolution, "episodes": seen.len(), "seasons": seasons }));
        }

        // The playlists' series copies, best first as in /api/sources.
        let mut copies: Vec<(ShowCopy, String, Vec<Value>)> = Vec::new();
        for c in ix.shows(tmdb) {
            let name = ix.show_of(c.login, &c.series).map_or(String::new(), |s| s.1);
            let episodes = self.provider_episodes_cached(ix, c.login, &c.series, &positions);
            copies.push((c, name, episodes));
        }
        copies.sort_by_key(|(c, name, _)| {
            (
                SourcePolicy::default().of(ix, true, tmdb).rank(name, c.quality as i64, None),
                -c.added,
            )
        });
        {
            let probes = self.probes.lock().unwrap();
            let sizes = self.sizes.lock().unwrap();
            for (c, name, episodes) in &copies {
                let mut seen: BTreeSet<(i64, i64)> = BTreeSet::new();
                let mut resolution = source_policy::resolution(name, c.quality as i64, None);
                for e in episodes {
                    let res = source_policy::resolution(name, c.quality as i64, e.get("probe"));
                    resolution = resolution.max(res);
                    let (Some(s), Some(n)) = (e["season"].as_i64(), e["episode"].as_i64()) else {
                        continue;
                    };
                    seen.insert((s, n));
                    let ep = eps.entry((s == 0, s, n)).or_default();
                    ep.playlist += 1;
                    ep.best = ep.best.max(res);
                    take(&mut ep.name, e["name"].as_str().map(str::to_string));
                    take(&mut ep.still, e["still"].as_str().map(str::to_string));
                    take(&mut ep.overview, e["overview"].as_str().map(str::to_string));
                    if let Some(key) = e["mediaKey"].as_str().filter(|k| !k.is_empty()) {
                        prefer_position(&mut ep.position, positions.get(key));
                        let probe = probes
                            .get(key)
                            .cloned()
                            .filter(|p| !p.is_null())
                            .or_else(|| e["probe"].is_object().then(|| e["probe"].clone()));
                        let (size, estimated) = playlist_file_size(sizes.map(), key, e.get("probe"));
                        let version = version_label(name, quality_label(c.quality)).0;
                        ep.cands.push(Cand { key: key.to_string(), origin: "playlist", from: ix.logins[c.login].name.clone(),
                            version: version.clone(), resolution: res, size, estimated,
                            episode_title: e["name"].as_str().filter(|t| !t.is_empty()).map(str::to_string),
                            row: json!({ "key": key, "origin": "playlist", "from": ix.logins[c.login].name, "version": version,
                                "quality": c.quality, "probe": probe, "file": name, "added": e["added"].as_i64().unwrap_or(0), "position": positions.get(key) }),
                            position: positions.get(key).cloned() });
                    }
                }
                let mut seasons: Vec<i64> = seen.iter().map(|(s, _)| *s).collect();
                seasons.dedup();
                summaries.push(json!({ "id": format!("pl:{}:{}", ix.logins[c.login].uid, c.series), "origin": "playlist", "from": ix.logins[c.login].name, "version": version_label(name, quality_label(c.quality)).0,
                    "quality": rank_quality(c.quality) as i32, "resolution": resolution, "episodes": seen.len(), "seasons": seasons }));
            }
        }

        let mut seasons: Vec<Value> = Vec::new();
        for ((_, season, episode), ep) in eps {
            let watched = ep.position.as_ref().is_some_and(|p| finished(p));
            // The copy a quick download would take, chosen as /api/sources chooses its recommended one:
            // the user's set source for this episode, else the resumed copy, else the policy's best.
            let chosen = if ep.cands.is_empty() {
                None
            } else {
                let pref = pref_value(core, true, tmdb, Some((season, episode)));
                ep.cands
                    .iter()
                    .find(|c| pref.as_ref().is_some_and(|p| pref_matches(p, &c.key)))
                    .or_else(|| {
                        ep.cands
                            .iter()
                            .filter(|c| c.position.as_ref().is_some_and(|p| meaningful(p)))
                            .max_by_key(|c| {
                                c.position
                                    .as_ref()
                                    .and_then(|p| p["t"].as_i64())
                                    .unwrap_or(0)
                            })
                    })
                    .or_else(|| {
                        ep.cands
                            .iter()
                            .min_by_key(|c| policy.rank_row(&c.row))
                    })
            };
            let default = chosen.map(|c| json!({ "key": c.key.clone(), "version": c.version.clone(), "origin": c.origin, "from": c.from.clone(),
                "resolution": c.resolution, "size": c.size, "estimated": c.estimated, "episodeTitle": c.episode_title.clone() }));
            let mut origins = json!({ "server": 0, "jellyfin": 0, "emby": 0, "silo": 0, "plex": 0, "playlist": ep.playlist });
            for (origin, count) in &ep.origins { origins[*origin] = json!(count); }
            let row = json!({ "season": season, "episode": episode, "name": ep.name, "still": ep.still, "overview": ep.overview,
                "sources": ep.origins.values().sum::<usize>() + ep.playlist, "bestResolution": ep.best,
                "origins": origins, "position": ep.position, "watched": watched, "default": default });
            match seasons.last_mut() {
                Some(last) if last["season"].as_i64() == Some(season) => {
                    last["episodes"].as_array_mut().unwrap().push(row)
                }
                _ => seasons.push(json!({ "season": season, "episodes": [row] })),
            }
        }
        json!({ "sources": summaries, "seasons": seasons })
    }

    /// GET /api/show-season-sources/<tmdb>/<season>[?source=<id>&sizes=1]: one season's episodes (all known
    /// across own files and playlist copies) and, per source owning files this season (server, Jellyfin, then
    /// playlists best first), its files in the season with sizes for a space estimate. Playlist episodes come
    /// from the cached lists (see show_sources). `sizes=1` with a `source` matching a playlist copy fetches
    /// that copy's missing exact sizes first (at most 32 keys, four at a time) and remembers them.
    pub(super) fn show_season_sources(
        &self,
        core: &Core,
        ix: &Index,
        tmdb: i64,
        season: i64,
        source_id: Option<&str>,
        sizes: bool,
    ) -> Value {
        use std::collections::{BTreeMap, BTreeSet};
        #[derive(Default)]
        struct Ep {
            name: Option<String>,
            still: Option<String>,
            overview: Option<String>,
            position: Option<Value>,
        }
        let positions = self.positions(core);
        let mut eps: BTreeMap<i64, Ep> = BTreeMap::new();
        let take = |slot: &mut Option<String>, v: Option<String>| {
            if slot.is_none() {
                *slot = v.filter(|t| !t.is_empty());
            }
        };
        let rank_of = |h: i64| {
            if h >= 2160 {
                4
            } else if h >= 1080 {
                3
            } else if h >= 720 {
                2
            } else if h > 0 {
                1
            } else {
                0
            }
        };
        let mut summaries: Vec<Value> = Vec::new();

        // Your files this season: one source per origin (server, then each media-server kind).
        let own: Vec<_> = media_files(core)
            .into_iter()
            .filter(|f| {
                f.tmdb == Some(tmdb) && f.kind == "episode" && f.season == Some(season as i32)
            })
            .collect();
        let origins = own_origins();
        let mut grouped: BTreeMap<&'static str, Vec<&crate::media::MediaFile>> = origins.iter().map(|&(o, _)| (o, Vec::new())).collect();
        for f in &own {
            if f.episode.is_some() {
                let origin = server_origin(&f.id).map_or("server", |s| s.0);
                if let Some(files) = grouped.get_mut(origin) { files.push(f); }
            }
        }
        for (origin, from) in origins {
            let mut files = grouped.remove(&origin).unwrap_or_default();
            if files.is_empty() {
                continue;
            }
            files.sort_by_key(|f| f.episode.unwrap_or(0));
            let mut seen: BTreeSet<i64> = BTreeSet::new();
            let mut resolution = 0i64;
            let mut labels: Vec<String> = Vec::new();
            let mut rows: Vec<Value> = Vec::new();
            for f in &files {
                let e = f.episode.unwrap_or(0) as i64;
                let name = f.path.rsplit(['\\', '/']).next().unwrap_or("");
                let (_, label) = picture(name);
                if !label.is_empty() && !labels.contains(&label) {
                    labels.push(label);
                }
                let probe = match (f.video_width, f.video_height) {
                    (Some(w), Some(h)) if w > 0 && h > 0 => {
                        Some(json!({ "width": w, "height": h }))
                    }
                    _ => None,
                };
                let res = source_policy::resolution(name, 0, probe.as_ref());
                resolution = resolution.max(res);
                seen.insert(e);
                let ep = eps.entry(e).or_default();
                take(&mut ep.name, f.ep_title.clone());
                take(&mut ep.still, f.still.clone());
                take(&mut ep.overview, f.ep_overview.clone());
                prefer_position(&mut ep.position, positions.get(&format!("own:{}", f.id)));
                rows.push(json!({ "key": format!("own:{}", f.id), "episode": e, "name": f.ep_title.as_deref().filter(|t| !t.is_empty()),
                    "file": name, "resolution": res, "size": f.size, "estimated": false, "downloadable": true, "added": f.added }));
            }
            let version = if labels.len() == 1 {
                labels[0].clone()
            } else if rows.len() == 1 {
                "1 file".into()
            } else {
                format!("{} files", rows.len())
            };
            summaries.push(json!({ "id": origin, "origin": origin,
                "from": from, "version": version, "quality": rank_of(resolution),
                "resolution": resolution, "episodes": seen.len(), "files": rows }));
        }

        // The playlists' series copies, best first as in show_sources, episodes filtered to this season.
        let mut copies: Vec<(ShowCopy, String, Vec<Value>)> = Vec::new();
        for c in ix.shows(tmdb) {
            let name = ix.show_of(c.login, &c.series).map_or(String::new(), |s| s.1);
            let episodes: Vec<Value> = self
                .provider_episodes_cached(ix, c.login, &c.series, &positions)
                .into_iter()
                .filter(|e| e["season"].as_i64() == Some(season))
                .collect();
            copies.push((c, name, episodes));
        }
        copies.sort_by_key(|(c, name, _)| {
            (
                SourcePolicy::default().of(ix, true, tmdb).rank(name, c.quality as i64, None),
                -c.added,
            )
        });

        // Exact sizes on request, for the one playlist copy named: at most 32 keys, remembered.
        if sizes {
            if let Some(want) = source_id {
                let missing: Vec<String> = copies
                    .iter()
                    .filter(|(c, _, _)| {
                        format!("pl:{}:{}", ix.logins[c.login].uid, c.series) == want
                    })
                    .flat_map(|(_, _, eps)| {
                        eps.iter()
                            .filter_map(|e| e["mediaKey"].as_str().map(str::to_string))
                    })
                    .filter(|k| !self.sizes.lock().unwrap().contains_key(k))
                    .take(32)
                    .collect();
                self.measure(core, ix, missing);
            }
        }
        {
            let cached = self.sizes.lock().unwrap();
            for (c, name, episodes) in &copies {
                if episodes.is_empty() {
                    continue;
                }
                let mut seen: BTreeSet<i64> = BTreeSet::new();
                let mut resolution = source_policy::resolution(name, c.quality as i64, None);
                let mut rows: Vec<Value> = Vec::new();
                for e in episodes {
                    let Some(n) = e["episode"].as_i64() else {
                        continue;
                    };
                    let res = source_policy::resolution(name, c.quality as i64, e.get("probe"));
                    resolution = resolution.max(res);
                    seen.insert(n);
                    let ep = eps.entry(n).or_default();
                    take(&mut ep.name, e["name"].as_str().map(str::to_string));
                    take(&mut ep.still, e["still"].as_str().map(str::to_string));
                    take(&mut ep.overview, e["overview"].as_str().map(str::to_string));
                    let key = e["mediaKey"].as_str().unwrap_or("").to_string();
                    prefer_position(&mut ep.position, positions.get(&key));
                    let (size, estimated) = playlist_file_size(cached.map(), &key, e.get("probe"));
                    rows.push(json!({ "key": key, "episode": n, "name": e["name"].as_str().filter(|t| !t.is_empty()),
                        "file": name, "resolution": res, "size": size, "estimated": estimated, "downloadable": true,
                        "added": e["added"].as_i64().unwrap_or(0) }));
                }
                if rows.is_empty() {
                    continue;
                }
                rows.sort_by_key(|r| r["episode"].as_i64().unwrap_or(0));
                summaries.push(json!({ "id": format!("pl:{}:{}", ix.logins[c.login].uid, c.series), "origin": "playlist",
                    "from": ix.logins[c.login].name, "version": version_label(name, quality_label(c.quality)).0,
                    "quality": rank_quality(c.quality) as i32, "resolution": resolution, "episodes": seen.len(), "files": rows }));
            }
        }

        let episodes: Vec<Value> = eps.into_iter()
            .map(|(episode, ep)| {
                let watched = ep.position.as_ref().is_some_and(|p| finished(p));
                json!({ "season": season, "episode": episode, "name": ep.name, "still": ep.still, "overview": ep.overview,
                    "position": ep.position, "watched": watched })
            })
            .collect();
        json!({ "season": season, "episodes": episodes, "sources": summaries })
    }

    /// Asks the playlists how large these files are, and remembers it. Not while a login is in use (gate.rs).
    fn measure(&self, core: &Core, ix: &Index, keys: Vec<String>) {
        let mut logins: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for key in keys {
            if let Some(login) = login_of(core, &key) {
                logins.entry(login).or_default().push(key);
            }
        }
        for (login, keys) in logins {
            let Some(lease) = background(core, &login, gate::Kind::Look, Duration::from_secs(4)) else {
                continue;
            };
            // As many at a time as the account allows, four at most.
            let together = core.provider.streams_allowed(&login).min(4);
            for batch in keys.chunks(together).take_while(|_| lease.ok()) {
                std::thread::scope(|scope| {
                    for key in batch {
                        scope.spawn(move || {
                            if let Some(n) = self
                                .source(core, ix, key)
                                .and_then(|(u, a)| self.size_of(&u, a.as_deref()))
                            {
                                self.sizes.lock().unwrap().insert(key.clone(), n);
                            }
                        });
                    }
                });
            }
        }
    }

    /// A file's size from a one-byte range request ("Content-Range: bytes 0-0/123456"), within 5 seconds.
    fn size_of(&self, input: &str, agent: Option<&str>) -> Option<u64> {
        let url = self.redirected(input, agent);
        let mut b = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .timeout(Duration::from_secs(5));
        if let Some(a) = agent {
            b = b.user_agent(a);
        }
        let r = b.build().get(&url).set("Range", "bytes=0-0").call().ok()?;
        r.header("Content-Range")
            .and_then(|c| c.rsplit('/').next())
            .and_then(|n| n.trim().parse().ok())
            .or_else(|| {
                (r.status() == 200)
                    .then(|| r.header("Content-Length").and_then(|n| n.parse().ok()))
                    .flatten()
            })
    }

    /// A torrent remembered under a key, else one with that hash, from the lists or the ones opened before.
    fn known_torrent(&self, key: &str, hash: &str) -> Option<Torrent> {
        let held = { self.opened_torrents.lock().unwrap().get(key).cloned() };
        let held = held.or_else(|| self.torrents.lock().unwrap().get(key).cloned());
        if held.is_some() {
            return held;
        }
        let opened = { self.opened_torrents.lock().unwrap().values().find(|t| t.hash.eq_ignore_ascii_case(hash)).cloned() };
        opened.or_else(|| self.torrents.lock().unwrap().values().find(|t| t.hash.eq_ignore_ascii_case(hash)).cloned())
    }

    /// Where a torrent key's file streams from, through TorrServer on `host` (the address the asker reached this PC
    /// on; 127.0.0.1 for the server's own use).
    ///
    /// The key is enough by itself, so one can be gone on with after a start or on another computer: what was found or opened
    /// under it, else its hash, which is all a torrent needs.
    pub(super) fn torrent_url(&self, core: &Core, key: &str, host: &str) -> Option<String> {
        let title = addons::Key::parse(key).filter(addons::Key::torrent)?;
        let (hash, after) = title.hash();
        // One lock at a time: a list being made has both, the other way round.
        let held = |key: &str| {
            let opened = self.opened_torrents.lock().unwrap().get(key).cloned();
            opened.or_else(|| self.torrents.lock().unwrap().get(key).cloned())
        };
        let by_hash = || (hash.len() >= 32).then(|| {
            let link = self.opened_torrents.lock().unwrap().values().find(|t| t.hash == hash).cloned();
            link.unwrap_or_else(|| Torrent { link: format!("magnet:?xt=urn:btih:{hash}"), hash: hash.into(), ..Default::default() })
        });
        let open = |t: &Torrent| {
            let mut q = HashMap::from([("link".to_string(), t.link.clone()), ("name".to_string(), t.name.clone())]);
            if let Some((s, e)) = title.at.filter(|(s, _)| *s > 0) {
                q.insert("s".into(), s.to_string());
                q.insert("e".into(), e.to_string());
            }
            core.search.play(&q, host).map_err(|(_, e)| eprintln!("torrent {key}: {e}"))
        };
        // One scan of the sources per ask, however many rows it looks at: a scan waits on the trackers and may probe playlist sizes.
        let mut scanned: Option<Value> = None;
        let found = |scanned: &mut Option<Value>, of: &dyn Fn(&Value) -> bool| {
            if scanned.is_none() {
                let ix = self.index()?;
                *scanned = Some(self.sources_run(core, &ix, title.show, title.tmdb, title.at, true, true, SourcePolicy::default(), &self.titles, |_, _| HashMap::new()));
            }
            let key = scanned.as_ref()?["sources"].as_array()?.iter().find(|r| of(r))?["key"].as_str()?.to_string();
            held(&key)
        };
        let known = held(key);
        let fails = |t: &Torrent| { self.failed_torrents.lock().unwrap().insert(t.hash.clone(), Instant::now()); };
        // A word on how it streams is a preference, not a condition: without one (or with a dead one) the best offered torrent still plays.
        let some = |r: &Value| r["origin"] == "torrent" && r["hash"].as_str().is_some_and(|h| !h.is_empty());
        // The list has its pick first, then the other torrents best first: the first torrent row is the one to try.
        let best = |scanned: &mut Option<Value>| found(scanned, &|r| r["origin"] == "torrent" && (r["pick"] == true || some(r)));
        let (t, to) = match known.or_else(by_hash).or_else(|| if hash.is_empty() { best(&mut scanned) } else { found(&mut scanned, &|r| r["hash"] == hash) }) {
            Some(t) => match open(&t) {
                Ok(to) => (t, to),
                // Not a season's: another has this episode.
                Err(()) if after => {
                    // A failed torrent with no hash is marked so a new scan picks another; asking after an old hash leaves the list as it was.
                    if hash.is_empty() { fails(&t); scanned = None; }
                    let t = best(&mut scanned)?;
                    let to = open(&t).map_err(|()| fails(&t)).ok()?;
                    (t, to)
                }
                Err(()) => { fails(&t); return None; }
            },
            None => return None,
        };
        self.opened_torrent(core, key, t);
        // Core's own use of it needs the whole address.
        Some(if host == "127.0.0.1" && to.starts_with('/') { format!("{}{to}", core.link.local_url()) } else { to })
    }

    /// Plays a torrent key: through the active debrid service when it already has it (Real-Debrid only when a person
    /// pressed play, as it has no cache check), else through this machine's TorrServer. A service that was tried and
    /// couldn't give a link falls back to the usual engine, with a note saying why.
    pub(super) fn play_torrent(&self, core: &Core, key: &str, host: &str, debrid: &Debrid) -> Option<String> {
        self.play_torrent_run(core, key, host, debrid, |core, r, at| debrid.open(core, r, at))
    }

    /// The play itself; `open` is the debrid open call, passed in so tests can see what the provider is asked for.
    fn play_torrent_run(
        &self,
        core: &Core,
        key: &str,
        host: &str,
        debrid: &Debrid,
        open: impl FnOnce(&Core, &TorrentRef, Option<(u32, u32)>) -> Play,
    ) -> Option<String> {
        let title = addons::Key::parse(key).filter(addons::Key::torrent)?;
        forget_note(key);
        let (hash, _) = title.hash();
        let hash = hash.trim().to_string();
        if !info_hash(&hash) {
            return self.torrent_url(core, key, host);
        }
        let active = debrid.active_scope(core);
        let service = active.as_ref().map(|(service, _)| service.as_str());
        let scope = active.as_ref().map(|(service, scope)| format!("{service}|{scope}")).unwrap_or_default();
        {
            // The player probes a torrent with play=1, then asks where to open it: share the provider's link once.
            let mut links = self.torrent_links.lock().unwrap();
            links.retain(|(_, _, _, at)| at.elapsed() < TORRENT_LINK_KEPT);
            if let Some(i) = links.iter().position(|(k, s, _, _)| k.as_str() == key && s == &scope) {
                return Some(links.remove(i).2);
            }
        }
        let known = self.known_torrent(key, &hash).unwrap_or_else(|| Torrent {
            link: format!("magnet:?xt=urn:btih:{hash}"),
            hash: hash.clone(),
            ..Default::default()
        });
        let magnet = known.link.trim();
        let magnet = if magnet.starts_with("magnet:") { magnet.to_string() } else { String::new() };
        let at = title.at.map(|(s, e)| {
            (
                s.clamp(0, i64::from(u32::MAX)) as u32,
                e.clamp(0, i64::from(u32::MAX)) as u32,
            )
        });
        // A torrent found by hash under another episode's key carries that episode's name. Passing it on would make
        // pick() prefer that exact name over the season and episode asked for, so an episode ask leaves it to pick().
        let file = match at {
            Some((s, e)) if !jasktv_engine::release::is_episode_file(&known.name, s, e) => "",
            _ => known.name.as_str(),
        };
        let r = TorrentRef { hash: &hash, magnet: &magnet, file, size: known.size };
        let try_provider = match service {
            Some("realdebrid") => true,
            Some(_) => debrid.instant_map(core, std::slice::from_ref(&r)).get(&hash).is_some(),
            None => false,
        };
        if try_provider {
            match open(core, &r, at) {
                Play::Link { url, .. } => {
                    self.opened_torrent(core, key, known);
                    let mut links = self.torrent_links.lock().unwrap();
                    links.retain(|(_, _, _, at)| at.elapsed() < TORRENT_LINK_KEPT);
                    if links.len() >= TORRENT_LINKS_MOST { links.remove(0); }
                    links.push((key.to_string(), scope, url.clone(), Instant::now()));
                    return Some(url);
                }
                Play::Fallback(note) => remember_note(key, note),
            }
        }
        self.torrent_url(core, key, host)
    }

    /// For a title the add-ons have no link for but do have torrents of, or whose links wouldn't play: the best torrent, as Play
    /// takes the best of any other source.
    pub(super) fn torrent_instead(&self, core: &Core, key: &str, host: &str) -> Option<String> {
        let title = addons::Key::parse(key)?;
        if !core.search.can_play() || !self.addons.has_torrents(core, &title) { return None; }
        let torrent_key = title.best_torrent().text();
        let to = self.torrent_url(core, &torrent_key, host)?;
        // An add-on's key fell back to this torrent: keep what it is, for Stream info and the row.
        let opened = {
            let opened = self.opened_torrents.lock().unwrap().get(&torrent_key).cloned();
            opened.or_else(|| self.torrents.lock().unwrap().get(&torrent_key).cloned())
        };
        if let Some(t) = opened { self.opened_torrent(core, key, t); }
        Some(to)
    }

    /// Keeps what was opened under a key.
    fn opened_torrent(&self, core: &Core, key: &str, t: Torrent) {
        let mut all = self.opened_torrents.lock().unwrap();
        if all.get(key).is_some_and(|had| had.link == t.link && now_ms() - had.at < 60_000) { return; }
        all.insert(key.to_string(), Torrent { at: now_ms(), ..t });
        if all.len() > OPENED_KEPT {
            let mut times: Vec<i64> = all.values().map(|t| t.at).collect();
            times.sort_unstable();
            let oldest = times[times.len() - OPENED_KEPT];
            all.retain(|_, t| t.at >= oldest);
        }
        save_opened(core, &all);
    }

    /// Drops a torrent's kept debrid link after the prober couldn't read it.
    pub(super) fn forget_torrent_link(&self, key: &str) {
        self.torrent_links.lock().unwrap().retain(|(k, _, _, _)| k != key);
    }

    /// Forgets a key's torrent when its add-on gives a direct link: the old torrent no longer describes what plays.
    pub(super) fn forget_torrent(&self, core: &Core, key: &str) {
        let mut all = self.opened_torrents.lock().unwrap();
        if all.remove(key).is_none() { return; }
        save_opened(core, &all);
    }

    /// POST /api/save: the server fetches a source into its library. Returns the library item's id.
    pub(super) fn save(&self, core: &Core, ix: &Index, v: &Value) -> Result<String, String> {
        let library = core.library.as_ref().ok_or("this server has no library")?;
        let key = v["key"].as_str().ok_or("no key")?;
        if key.strip_prefix("own:").is_some_and(|id| core.media.as_ref().is_some_and(|m| m.file(id).is_some())) { return Err("It’s there already.".into()); }
        if key.starts_with("tor|") && !core.search.can_play() { return Err("This device can’t fetch torrents. Send it to your media server instead.".into()); }
        let (url, agent) = self.fetched_from(core, Some(ix), key)?;
        let show = v["show"].as_bool().unwrap_or(false);
        let tmdb = v["tmdb"].as_i64().ok_or("no tmdb")?;
        let info = ix.info(show, tmdb);
        let d = details(core, show, tmdb);
        let title = info
            .as_ref()
            .map(|i| i.title.clone())
            .or_else(|| {
                d.as_ref()
                    .and_then(|d| d["title"].as_str().map(String::from))
            })
            .ok_or("unknown title")?;
        let (season, episode) = (v["season"].as_i64(), v["episode"].as_i64());
        let label = v["version"].as_str().unwrap_or("").to_string();
        library.add(&json!({ "kind": if show { "episode" } else { "movie" }, "tmdb": tmdb, "title": title, "key": key,
            "year": info.as_ref().and_then(|i| i.year), "season": season, "episode": episode, "episode_title": v["episodeTitle"],
            "label": label, "poster": info.and_then(|i| i.poster.clone()), "url": url, "agent": agent, "by": v["by"] }))
    }

    /// Where the library fetches a copy from now, and how the playlist wants its player to call itself.
    pub(super) fn fetched_from(&self, core: &Core, ix: Option<&Index>, key: &str) -> Result<(String, Option<String>), String> {
        // Kept on disk, so without core's token.
        let own = |to: String| match to.strip_prefix(&core.link.local_url()) { Some(rest) => format!("{}{rest}", core.link.local_address()), None => to };
        if key.starts_with("tor|") {
            return Ok((own(self.torrent_url(core, key, "127.0.0.1").ok_or("That torrent couldn't be opened")?), None));
        }
        // These are asked for anew by /api/direct each time.
        if key.starts_with("own:") || addons::opens_for_play_only(key) { return Ok((saved_address(key, String::new(), &core.link.local_address()), None)); }
        let (url, agent) = ix.and_then(|ix| self.source(core, ix, key)).ok_or("can't find that copy")?;
        Ok((own(url), agent))
    }

    /// POST /api/save-batch: save each item in turn (at most 100), reporting the queued ids and per-item errors
    /// by index, so one bad copy doesn't lose the rest of a season download.
    pub(super) fn save_batch(&self, core: &Core, ix: &Index, items: &[Value]) -> Value {
        let mut ids: Vec<Value> = Vec::new();
        let mut errors: Vec<Value> = Vec::new();
        for (index, item) in items.iter().take(100).enumerate() {
            match self.save(core, ix, item) {
                Ok(id) => ids.push(json!(id)),
                Err(e) => errors.push(json!({ "index": index, "error": e })),
            }
        }
        json!({ "ok": errors.is_empty(), "queued": ids.len(), "ids": ids, "errors": errors })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::media_servers;

    /// The away line tests share the one process-wide away state, so they run one at a time.
    static AWAY_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-sources-{tag}-{}-{}", std::process::id(), crate::link::now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config(prowlarr: &str, torrserver: &str) -> crate::Config {
        crate::Config {
            listen: "127.0.0.1:0".into(),
            account_server: String::new(),
            prowlarr_url: prowlarr.into(),
            prowlarr_key: if prowlarr.is_empty() { String::new() } else { "test-key".into() },
            torrserver_url: torrserver.into(),
            torrserver_public_url: String::new(),
            max_results: 50,
            services: Vec::new(),
            torrent_cache_gb: 0.0,
            image_cache_gb: 0.0,
            role: "full".into(),
            advertise: Vec::new(),
            public_url: String::new(),
            library_dir: String::new(),
        }
    }

    fn core_at(tag: &str, cfg: crate::Config) -> (Arc<Core>, PathBuf) {
        let dir = temp_dir(tag);
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("core.db"), link.clone(), provider.clone(), false).unwrap();
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
        let images = Arc::new(crate::images::Images::new(dir.join("images"), 0));
        let meta = Arc::new(crate::meta::Meta::new(dir.join("meta")));
        let anime = crate::anime::Anime::nobody(&dir.join("anime"));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let search = crate::search::Search::new(cfg, services.clone());
        let api = crate::api::Api::new(dir.join("api"));
        let core = Arc::new(Core {
            account_panel: String::new(),
            listen: "127.0.0.1:0".into(),
            tickets: Default::default(),
            hosts: Vec::new(),
            shared,
            guides,
            status_now: std::sync::atomic::AtomicBool::new(false),
            search,
            link,
            provider,
            matcher,
            services,
            lan,
            tv: Default::default(),
            images,
            meta,
            anime,
            library: None,
            media: None,
            api,
        });
        (core, dir)
    }

    /// One local server: an add-on with a direct stream and a torrent, Prowlarr's search, and TorrServer's stat.
    fn local_server(addon_hash: &str, prowlarr_hash: &str) -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let (a, b) = (addon_hash.to_string(), prowlarr_hash.to_string());
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let url = r.url().to_string();
                let body = if url.contains("/manifest.json") {
                    json!({ "id": "k", "name": "Torr", "resources": ["stream"], "types": ["movie", "series"], "idPrefixes": ["tt"] })
                } else if url.contains("/stream/movie/tt77.json") {
                    json!({ "streams": [
                        { "name": "Direct 720p", "title": "Film.2020.720p.mkv", "url": "https://cdn.example/film.mkv", "behaviorHints": { "filename": "Film.2020.720p.mkv" } },
                        { "name": "Magnet 2160p", "title": "Film.2020.2160p.mkv", "infoHash": a.clone(), "fileIdx": 0, "behaviorHints": { "filename": "Film.2020.2160p.mkv" } }
                    ] })
                } else if url.contains("/api/v1/search") {
                    let item = json!({ "title": "Film 2020 1080p BluRay", "indexer": "Test", "size": 2_000_000_000u64, "seeders": 1,
                        "infoHash": b.clone(), "magnetUrl": format!("magnet:?xt=urn:btih:{b}"), "protocol": "torrent" });
                    json!([item])
                } else if url.contains("/stream/stat") {
                    json!({ "file_stats": [{ "id": 0, "path": "Film.mkv", "length": 100 }] })
                } else {
                    let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
                    continue;
                };
                let _ = r.respond(tiny_http::Response::from_string(body.to_string()));
            }
        });
        base
    }

    fn install_addon(core: &Core, base: &str) {
        core.link
            .put_and_share("st", "stremioAddons", json!([{ "manifestUrl": format!("{base}/k/manifest.json"), "name": "Torr" }]), |_| {})
            .unwrap();
    }

    /// Cinemeta's answer, already kept, so details("movie", 77) asks nobody for a TMDB key.
    fn cinemeta(dir: &PathBuf, id: i64, imdb: &str) {
        let meta = dir.join("meta");
        std::fs::create_dir_all(&meta).unwrap();
        let mut ids = serde_json::Map::new();
        ids.insert(format!("movie:{id}"), json!(imdb));
        std::fs::write(meta.join("cinemeta-ids.json"), serde_json::to_vec(&Value::Object(ids)).unwrap()).unwrap();
        let key = format!("cinemeta meta/movie/{imdb}.json");
        let body = json!({ "meta": { "id": imdb, "type": "movie", "name": "Film", "year": "2020", "imdb_id": imdb,
            "poster": "https://img.example/p.jpg", "background": "https://img.example/b.jpg", "description": "About it.",
            "released": "2020-01-01T00:00:00.000Z", "releaseInfo": "2020", "imdbRating": "7.5", "runtime": "100 min", "genres": ["Drama"], "videos": [] } });
        std::fs::write(meta.join(format!("{:x}.json", Sha256::digest(key.as_bytes()))), serde_json::to_vec(&body).unwrap()).unwrap();
    }

    fn add_server_catalog(core: &Core, kind: media_servers::Kind, files: Vec<crate::media::MediaFile>) {
        let setting = kind.setting();
        core.link
            .put_record("st", setting, json!({ "base": format!("http://{}.test", kind.origin()), "token": "t", "user": "u", "name": kind.label() }))
            .unwrap();
        let c = media_servers::connections(&core.link, kind).into_iter().next().unwrap();
        let catalog = media_servers::Catalog { connection: Some(c.clone()), files, positions: Default::default(), error: None, refreshed: Some(1) };
        let mut held = core.api.servers.catalog.write().unwrap();
        core.api.servers.install_catalog_locked(&mut held, &c, catalog);
    }

    fn reset_origin_checks() { ORIGIN_CHECKS.with(|c| c.set(0)); }
    fn origin_checks() -> usize { ORIGIN_CHECKS.with(|c| c.get()) }

    #[test]
    fn every_media_server_kind_is_listed_as_its_own_origin_in_sources_and_show_sources() {
        let (core, dir) = core_at("origins", config("", ""));
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        for kind in media_servers::Kind::ALL {
            let p = kind.prefix();
            add_server_catalog(&core, kind, vec![
                crate::media::MediaFile { id: format!("{p}film"), path: format!("{}.mkv", kind.origin()), title: Some("Film".into()), kind: "movie".into(), tmdb: Some(77), ..Default::default() },
                crate::media::MediaFile { id: format!("{p}ep"), path: format!("{} s01e01.mkv", kind.origin()), title: Some("Show".into()), kind: "episode".into(), tmdb: Some(77), season: Some(1), episode: Some(1), ..Default::default() },
            ]);
        }
        let out = core.api.sources(&core, &ix, false, 77, None, false, false, SourcePolicy::default(), &Debrid::new(), &ExtTitles::at(&dir));
        let rows = out["sources"].as_array().unwrap();
        for kind in media_servers::Kind::ALL {
            let got = rows.iter().find(|r| r["key"] == format!("own:{}film", kind.prefix())).unwrap_or_else(|| panic!("{} missing from /api/sources", kind.origin()));
            assert_eq!(got["origin"], kind.origin());
            assert_eq!(got["from"], kind.label());
        }
        reset_origin_checks();
        let shows = core.api.show_sources(&core, &ix, 77);
        assert!(origin_checks() <= 4, "show sources checked each own file's origin once per kind: {}", origin_checks());
        let origins: Vec<&str> = shows["sources"].as_array().unwrap().iter().filter_map(|s| s["origin"].as_str()).collect();
        for kind in media_servers::Kind::ALL {
            assert!(origins.contains(&kind.origin()), "{} missing from /api/show-sources: {origins:?}", kind.origin());
        }
        let ep = &shows["seasons"][0]["episodes"][0];
        for kind in media_servers::Kind::ALL {
            assert_eq!(ep["origins"][kind.origin()], 1, "{} count", kind.origin());
        }
        assert_eq!(ep["sources"], 4);
        reset_origin_checks();
        let season = core.api.show_season_sources(&core, &ix, 77, 1, None, false);
        assert_eq!(season["episodes"].as_array().map(Vec::len), Some(1), "{season}");
        assert_eq!(origin_checks(), 4, "season sources checked each own file's origin once per kind: {}", origin_checks());
        let summaries = season["sources"].as_array().unwrap_or_else(|| panic!("season sources missing: {season}"));
        for kind in media_servers::Kind::ALL {
            let got = summaries
                .iter()
                .find(|s| s["origin"] == kind.origin())
                .unwrap_or_else(|| panic!("{} missing from /api/show-season-sources: {season}", kind.origin()));
            assert_eq!(got["from"], kind.label());
            let files = got["files"].as_array().unwrap_or_else(|| panic!("{} season source has no files: {season}", kind.origin()));
            let file = files
                .iter()
                .find(|f| f["key"] == format!("own:{}ep", kind.prefix()))
                .unwrap_or_else(|| panic!("{} file missing from season sources: {season}", kind.origin()));
            assert_eq!(file["file"], format!("{} s01e01.mkv", kind.origin()));
            assert_eq!(file["episode"].as_i64(), Some(1));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_debrid_key_leaves_rows_as_they_were_with_only_instant_null() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let base = local_server(&a, &b);
        let (core, dir) = core_at("no-key", config(&base, &base));
        let titles = ExtTitles::at(&dir);
        install_addon(&core, &base);
        cinemeta(&dir, 77, "tt77");
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        let out = core.api.sources(&core, &ix, false, 77, None, true, true, SourcePolicy::default(), &Debrid::new(), &titles);
        let rows = out["sources"].as_array().unwrap();
        assert!(rows.iter().any(|r| r["origin"] == "addon"), "{out}");
        assert_eq!(rows.iter().filter(|r| r["origin"] == "torrent").count(), 2, "{out}");
        assert!(rows.iter().all(|r| r.get("instant").is_some_and(|v| v.is_null())), "every row has instant:null");
        let origins: Vec<&str> = rows.iter().map(|r| r["origin"].as_str().unwrap()).collect();
        let first_torrent = origins.iter().position(|o| *o == "torrent").unwrap();
        assert!(origins[..first_torrent].iter().all(|o| *o == "addon"), "{origins:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn addon_and_prowlarr_torrents_are_checked_together_and_instant_sorts_first_in_their_group() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let base = local_server(&a, &b);
        let (core, dir) = core_at("batch", config(&base, &base));
        let titles = ExtTitles::at(&dir);
        install_addon(&core, &base);
        cinemeta(&dir, 77, "tt77");
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        // With no instant answer, whatever the engine's own order is.
        let plain = core.api.sources_run(&core, &ix, false, 77, None, true, true, SourcePolicy::default(), &titles, |_, _| HashMap::new());
        let normal: Vec<String> = plain["sources"].as_array().unwrap().iter()
            .filter(|r| r["origin"] == "torrent").filter_map(|r| r["hash"].as_str().map(str::to_string)).collect();
        assert_eq!(normal.len(), 2, "{plain}");
        let late = normal[1].clone();
        let service = if late == a { Service::Premiumize } else { Service::TorBox };
        let asked = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let log = asked.clone();
        let late_for_check = late.clone();
        let out = core.api.sources_run(&core, &ix, false, 77, None, true, true, SourcePolicy::default(), &titles, move |_, refs| {
            log.lock().unwrap().push(refs.iter().map(|r| r.hash.to_string()).collect());
            HashMap::from([(late_for_check, service)])
        });
        {
            let calls = asked.lock().unwrap();
            assert_eq!(calls.len(), 1, "one check request for all torrents");
            let mut got = calls[0].clone();
            got.sort();
            let mut want = vec![a.clone(), b.clone()];
            want.sort();
            assert_eq!(got, want, "add-on magnet and Prowlarr torrent together");
        }
        let rows = out["sources"].as_array().unwrap();
        let by_hash = |h: &str| rows.iter().find(|r| r["hash"].as_str() == Some(h)).unwrap();
        assert_eq!(by_hash(&late)["instant"].as_str(), Some(service.name()));
        assert!(by_hash(&normal[0])["instant"].is_null());
        assert!(rows.iter().filter(|r| r["origin"] != "torrent").all(|r| r["instant"].is_null()));
        let origins: Vec<&str> = rows.iter().map(|r| r["origin"].as_str().unwrap()).collect();
        let first_torrent = origins.iter().position(|o| *o == "torrent").unwrap();
        assert!(origins[..first_torrent].iter().all(|o| *o != "torrent"), "only inside the torrent group");
        let order: Vec<&str> = rows.iter().filter(|r| r["origin"] == "torrent").filter_map(|r| r["hash"].as_str()).collect();
        assert_eq!(order, [late.as_str(), normal[0].as_str()], "the instant torrent comes first");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn realdebrid_is_never_marked_instant_in_the_list() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let base = local_server(&a, &b);
        let (core, dir) = core_at("rd", config(&base, &base));
        let titles = ExtTitles::at(&dir);
        install_addon(&core, &base);
        cinemeta(&dir, 77, "tt77");
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-secret" }), |_| {})
            .unwrap();
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        let out = core.api.sources(&core, &ix, false, 77, None, true, true, SourcePolicy::default(), &Debrid::new(), &titles);
        let rows = out["sources"].as_array().unwrap();
        assert_eq!(rows.iter().filter(|r| r["origin"] == "torrent").count(), 2);
        assert!(rows.iter().all(|r| r["instant"].is_null()), "Real-Debrid has no documented cache check");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playback_falls_back_to_the_engine_and_records_the_note() {
        let base = local_server(&"a".repeat(40), &"b".repeat(40));
        let (core, dir) = core_at("play", config(&base, &base));
        let hash = "c".repeat(40);
        let key = format!("tor|movie:77|{hash}");
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-secret" }), |_| {})
            .unwrap();
        core.api.opened_torrents.lock().unwrap().insert(
            key.clone(),
            Torrent {
                link: format!("magnet:?xt=urn:btih:{hash}\nbad"),
                name: "Film.mkv".into(),
                hash: hash.clone(),
                from: "Test".into(),
                size: Some(100),
                at: 0,
            },
        );
        let url = core.api.play_torrent(&core, &key, "127.0.0.1", &Debrid::new()).expect("the engine takes over");
        assert!(url.starts_with(&base) && url.contains("/stream/"), "{url}");
        let note = torrent_note(&key).expect("the fallback is noted");
        assert!(note.contains("Playing it another way") && !note.contains("rd-secret"), "{note}");
        core.link.remove_and_share("st", "debrid", |_| {}).unwrap();
        let again = core.api.play_torrent(&core, &key, "127.0.0.1", &Debrid::new()).expect("the engine opens");
        assert!(again.starts_with(&base));
        assert!(torrent_note(&key).is_none(), "an old note doesn't linger into the next play");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torrent_probe_and_the_play_that_follows_open_through_the_service_once() {
        let (core, dir) = core_at("play-once", config("", ""));
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-secret" }), |_| {})
            .unwrap();
        let key = format!("tor|movie:77|{}", "a".repeat(40));
        let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let probe = opens.clone();
        let probe = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            probe.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/film".into(), headers: Vec::new() }
        }).expect("the probe opens");
        let play = opens.clone();
        let play = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            play.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/film".into(), headers: Vec::new() }
        }).expect("the play opens");
        assert_eq!((probe.as_str(), play.as_str()), ("https://cdn.example/film", "https://cdn.example/film"));
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1, "the probe and the play that follows asked the service twice");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_torrent_open_is_not_kept_for_the_next_play() {
        let (core, dir) = core_at("play-retry", config("", "http://127.0.0.1:1"));
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-secret" }), |_| {})
            .unwrap();
        let key = format!("tor|movie:77|{}", "b".repeat(40));
        let first = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| Play::Fallback("not ready".into()));
        assert!(first.is_none(), "nothing to play without the service or engine: {first:?}");
        let tried = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = tried.clone();
        let second = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/again".into(), headers: Vec::new() }
        });
        assert_eq!(second.as_deref(), Some("https://cdn.example/again"));
        assert_eq!(tried.load(std::sync::atomic::Ordering::SeqCst), 1, "a failed open was kept instead of asking the service again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torrent_link_that_was_unusable_is_not_served_again() {
        let (core, dir) = core_at("play-consumed", config("", "http://127.0.0.1:1"));
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-secret" }), |_| {})
            .unwrap();
        let key = format!("tor|movie:77|{}", "1".repeat(40));
        let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = opens.clone();
        let first = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/dead".into(), headers: Vec::new() }
        });
        assert_eq!(first.as_deref(), Some("https://cdn.example/dead"));
        // The probe's saved link is handed to the player once, then dropped; a failed play asks again.
        let seen = opens.clone();
        let second = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/never-asked".into(), headers: Vec::new() }
        });
        assert_eq!(second.as_deref(), Some("https://cdn.example/dead"));
        let seen = opens.clone();
        let third = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/fresh".into(), headers: Vec::new() }
        });
        assert_eq!(third.as_deref(), Some("https://cdn.example/fresh"));
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 2, "a link that failed to read was served again instead of asking the service");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torrent_link_ffprobe_could_not_read_is_not_kept_for_the_next_play() {
        let (base, _asked) = {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let base = format!("http://{}", server.server_addr());
            let asked = Arc::new(Mutex::new(0usize));
            let seen = asked.clone();
            std::thread::spawn(move || {
                use std::io::Read as _;
                for mut r in server.incoming_requests() {
                    let url = r.url().to_string();
                    let path = url.split('?').next().unwrap_or(&url);
                    let mut body = String::new();
                    let _ = r.as_reader().read_to_string(&mut body);
                    *seen.lock().unwrap() += 1;
                    if r.method().as_str() == "POST" && path == "/torrents/addMagnet" {
                        let _ = r.respond(tiny_http::Response::from_string(json!({ "id": "rd1" }).to_string()).with_status_code(201));
                    } else if r.method().as_str() == "GET" && path == "/torrents/info/rd1" {
                        let v = json!({ "status": "downloaded", "files": [{ "id": 4, "path": "Film.mkv", "bytes": 100, "selected": 1 }], "links": ["https://real.example/dl"] });
                        let _ = r.respond(tiny_http::Response::from_string(v.to_string()));
                    } else if r.method().as_str() == "POST" && path == "/unrestrict/link" {
                        let _ = r.respond(tiny_http::Response::from_string(json!({ "download": "http://127.0.0.1:1/dead.mkv" }).to_string()));
                    } else if (r.method().as_str() == "POST" && path == "/torrents/selectFiles/rd1") || (r.method().as_str() == "DELETE" && path == "/torrents/delete/rd1") {
                        let _ = r.respond(tiny_http::Response::empty(204));
                    } else {
                        let _ = r.respond(tiny_http::Response::from_string("{}").with_status_code(404));
                    }
                }
            });
            (base, asked)
        };
        let (mut core, dir) = core_at("play-probe-dead", config("", "http://127.0.0.1:1"));
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-secret" }), |_| {})
            .unwrap();
        {
            let core_mut = Arc::get_mut(&mut core).expect("the test owns the only core");
            let api_mut = Arc::get_mut(&mut core_mut.api).expect("the test owns the only api");
            api_mut.debrid = Debrid::at(&base);
        }
        let key = format!("tor|movie:77|{}", "3".repeat(40));
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        assert!(core.api.read_probe(&core, &ix, &key, Ask::Play, crate::api::gate::Player::Near(None)).is_none(), "ffprobe could not read the dead link");
        let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = opens.clone();
        let next = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/fresh".into(), headers: Vec::new() }
        });
        assert_eq!(next.as_deref(), Some("https://cdn.example/fresh"));
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 1, "a link ffprobe could not read was kept for the next play");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torrent_link_is_not_reused_after_the_debrid_key_changes() {
        let (core, dir) = core_at("play-new-key", config("", "http://127.0.0.1:1"));
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-first" }), |_| {})
            .unwrap();
        let key = format!("tor|movie:77|{}", "2".repeat(40));
        let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = opens.clone();
        let first = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/first-account".into(), headers: Vec::new() }
        });
        assert_eq!(first.as_deref(), Some("https://cdn.example/first-account"));
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-second" }), |_| {})
            .unwrap();
        let seen = opens.clone();
        let second = core.api.play_torrent_run(&core, &key, "127.0.0.1", &Debrid::new(), move |_: &Core, _: &TorrentRef, _: Option<(u32, u32)>| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Play::Link { url: "https://cdn.example/second-account".into(), headers: Vec::new() }
        });
        assert_eq!(second.as_deref(), Some("https://cdn.example/second-account"));
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 2, "a link minted for the old key was served under the new key");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_local_title_uses_its_stored_metadata_for_prowlarr_without_tmdb() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let base = local_server(&a, &b);
        let (core, dir) = core_at("local", config(&base, &base));
        let titles = ExtTitles::at(&dir);
        let id = titles
            .put(false, "tt77", json!({ "id": "tt77", "type": "movie", "name": "Film", "year": 2020, "imdb_id": "tt77", "runtime": 100 }))
            .unwrap();
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        let out = core.api.sources_run(&core, &ix, false, id, None, true, false, SourcePolicy::default(), &titles, |_, _| HashMap::new());
        let rows = out["sources"].as_array().unwrap();
        assert!(rows.iter().any(|r| r["origin"] == "torrent" && r["from"] == "Test"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_episode_asked_after_another_leaves_the_file_to_the_episode_not_the_old_name() {
        let (core, dir) = core_at("after", config("", ""));
        let hash = "d".repeat(40);
        let after = format!("tor|show:77:1:2|after.{hash}");
        core.link
            .put_and_share("st", "debrid", json!({ "service": "realdebrid", "key": "rd-secret" }), |_| {})
            .unwrap();
        core.api.opened_torrents.lock().unwrap().insert(
            format!("tor|show:77:1:1|{hash}"),
            Torrent {
                link: format!("magnet:?xt=urn:btih:{hash}"),
                name: "Show.S01E01.mkv".into(),
                hash: hash.clone(),
                from: "Add-on".into(),
                size: Some(100),
                at: 0,
            },
        );
        let asked = Arc::new(Mutex::new(Vec::<(String, Option<(u32, u32)>)>::new()));
        let seen = asked.clone();
        let url = core
            .api
            .play_torrent_run(&core, &after, "127.0.0.1", &Debrid::new(), move |_, r, at| {
                seen.lock().unwrap().push((r.file.to_string(), at));
                Play::Link { url: "https://cdn.example/episode".into(), headers: Vec::new() }
            })
            .expect("the service plays it");
        assert_eq!(url, "https://cdn.example/episode");
        assert_eq!(
            asked.lock().unwrap().as_slice(),
            [("".to_string(), Some((1, 2)))],
            "E01's file name must not be handed over for an E02 ask"
        );

        // A remembered name that really is this episode stays, and a film's file name stays too.
        let second_hash = "e".repeat(40);
        let second = format!("tor|show:77:1:2|after.{second_hash}");
        core.api.opened_torrents.lock().unwrap().insert(
            second.clone(),
            Torrent {
                link: format!("magnet:?xt=urn:btih:{second_hash}"),
                name: "Show.S01E02.mkv".into(),
                hash: second_hash,
                from: "Add-on".into(),
                size: Some(100),
                at: 0,
            },
        );
        let kept = Arc::new(Mutex::new(String::new()));
        let seen = kept.clone();
        core.api
            .play_torrent_run(&core, &second, "127.0.0.1", &Debrid::new(), move |_, r, _| {
                *seen.lock().unwrap() = r.file.to_string();
                Play::Link { url: "https://cdn.example/second".into(), headers: Vec::new() }
            })
            .expect("the service plays it");
        assert_eq!(kept.lock().unwrap().as_str(), "Show.S01E02.mkv");

        let film_hash = "f".repeat(40);
        let film = format!("tor|movie:77|{film_hash}");
        core.api.opened_torrents.lock().unwrap().insert(
            film.clone(),
            Torrent {
                link: format!("magnet:?xt=urn:btih:{film_hash}"),
                name: "Film.2020.mkv".into(),
                hash: film_hash,
                from: "Add-on".into(),
                size: Some(100),
                at: 0,
            },
        );
        let kept = Arc::new(Mutex::new(String::new()));
        let seen = kept.clone();
        core.api
            .play_torrent_run(&core, &film, "127.0.0.1", &Debrid::new(), move |_, r, _| {
                *seen.lock().unwrap() = r.file.to_string();
                Play::Link { url: "https://cdn.example/film".into(), headers: Vec::new() }
            })
            .expect("the service plays it");
        assert_eq!(kept.lock().unwrap().as_str(), "Film.2020.mkv");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_pages_read_their_cached_probes_and_sizes_without_copying_every_entry() {
        let (core, dir) = core_at("kept-maps", config("", ""));
        for i in 0..64u64 {
            core.api.probes.lock().unwrap().insert(format!("other|{i}"), json!({ "width": 1920, "height": 1080 }));
            core.api.sizes.lock().unwrap().insert(format!("other|{i}"), i);
        }
        let titles = ExtTitles::at(&dir);
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        let _ = count_kept_clones(true);
        let out = core.api.sources_run(&core, &ix, false, 77, None, false, false, SourcePolicy::default(), &titles, |_, _| HashMap::new());
        assert_eq!(out["sources"].as_array().map(Vec::len), Some(0), "{out}");
        assert_eq!(count_kept_clones(false), 0, "sources copied every cached probe or size");

        let _ = count_kept_clones(true);
        let show = core.api.show_sources(&core, &ix, 77);
        assert_eq!(show["seasons"].as_array().map(Vec::len), Some(0), "{show}");
        assert_eq!(count_kept_clones(false), 0, "show sources copied every cached probe or size");

        let _ = count_kept_clones(true);
        let season = core.api.show_season_sources(&core, &ix, 77, 1, None, false);
        assert_eq!(season["episodes"].as_array().map(Vec::len), Some(0), "{season}");
        assert_eq!(count_kept_clones(false), 0, "season sources copied every cached size");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A core with two own films of TMDB 7, both two hours long: 8 GB and 1 GB.
    fn away_core(dir: &std::path::Path) -> Arc<Core> {
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("media.json"), json!({ "files": [
            { "id": "big", "path": "/media/big.mkv", "size": 8_000_000_000u64, "kind": "movie", "tmdb": 7, "title": "Film", "added": 1 },
            { "id": "small", "path": "/media/small.mkv", "size": 1_000_000_000u64, "kind": "movie", "tmdb": 7, "title": "Film", "added": 1 }
        ] }).to_string()).unwrap();
        let saved = json!({
            "access_secret": "test-secret", "server": "https://account.example.invalid", "token": "jt1.test.token",
            "device_id": "client", "email": "tv@example.invalid", "account_key": jasktv_engine::crypto::key_to_text(&[0u8; 32]),
            "record_rev": 0, "tag": "tagtag12"
        });
        std::fs::write(dir.join("away-state.json"), saved.to_string()).unwrap();
        std::fs::write(dir.join("synced.json"), json!({ "shared": [["core", "test-home", {}]] }).to_string()).unwrap();
        let link = crate::link::Link::load(dir.join("away-state.json"), "https://account.example.invalid", 0, "full", vec![]);
        link.set_in_app(String::new());
        let provider = crate::provider::Provider::new(dir.join("provider"), link.clone(), false);
        let matcher = crate::matcher::Matcher::new(dir.join("away-core.db"), link.clone(), provider.clone(), false).unwrap();
        let services = Arc::new(crate::services::Services::new(dir.join("services"), &[], 0));
        let shared = crate::shared::Shared::new(link.clone(), matcher.clone(), provider.clone(), dir.join("shared"));
        let guides = crate::guides::Guides::new(link.clone(), matcher.clone(), provider.clone(), dir.join("guides"));
        let images = Arc::new(crate::images::Images::new(dir.join("images"), 0));
        let meta = Arc::new(crate::meta::Meta::new(dir.join("meta")));
        let anime = crate::anime::Anime::nobody(&dir.join("anime"));
        let lan = crate::lanpeer::LanPeer::new(link.clone(), matcher.clone(), None);
        let search = crate::search::Search::new(config("", ""), services.clone());
        let api = Api::new(dir.join("api"));
        *api.begun.lock().unwrap() = (link.sign_in_epoch(), std::time::Instant::now());
        api.whole.store(true, std::sync::atomic::Ordering::SeqCst);
        Arc::new(Core {
            account_panel: String::new(), listen: "127.0.0.1:0".into(), tickets: Default::default(), hosts: Vec::new(),
            shared, guides, status_now: std::sync::atomic::AtomicBool::new(false), search, link, provider, matcher,
            services, lan, tv: Default::default(), images, meta, anime,
            library: None, media: None, api,
        })
    }

    fn install_home(core: &Core, dir: &std::path::Path) {
        let files = crate::media::Media::new(&dir.join("media")).list_full();
        core.api.remote_media.install_for_test(core, files);
    }

    /// Two home copies: a slow line takes the smaller one and says why; a fast or unknown line leaves the first.
    #[test]
    fn a_slow_line_to_home_picks_the_fitting_copy_and_sources_says_why() {
        let _one = AWAY_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("away-pick");
        let core = away_core(&dir);
        *core.api.index.write().unwrap() = Some(Arc::new(crate::api::catalogue::Made::new(vec![]).index()));
        for key in ["own:big", "own:small"] {
            core.api.probes.lock().unwrap().insert(key.into(), json!({ "duration": 7200.0 }));
        }
        let ask = |bps: Option<u64>| crate::away::with_line_for_test("test-home", bps, || {
            install_home(&core, &dir);
            let (code, v) = core.api.handle(&core, &["sources", "movie", "7"], &HashMap::new(), None).unwrap();
            assert_eq!(code, 200);
            v
        });
        let slow = ask(Some(5_000_000));
        let rows = slow["sources"].as_array().unwrap();
        assert_eq!(rows[0]["key"], "own:small", "the 1 GB copy fits 5 Mbit/s over two hours");
        assert_eq!(rows[0]["recommended"], true);
        assert_eq!(rows[1]["recommended"], false);
        assert_eq!(rows[1]["key"], "own:big");
        assert_eq!(rows[0]["reason"].as_str(), Some(AWAY_SLOW_REASON));
        assert!(rows[1]["reason"].is_null(), "the copy left out says nothing");
        for (bps, want_big) in [(Some(50_000_000), true), (None, true)] {
            let got = ask(bps);
            let rows = got["sources"].as_array().unwrap();
            assert_eq!(rows[0]["key"], if want_big { "own:big" } else { "own:small" }, "{bps:?}");
            assert_eq!(rows[0]["recommended"], true, "{bps:?}");
            assert!(rows[0]["reason"].is_null(), "a fast or unknown line says nothing: {bps:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The title page recommends the copy that fits a slow line; a fast or unknown line keeps the first.
    #[test]
    fn a_slow_line_to_home_chooses_the_fitting_copy_on_the_title_page_too() {
        let _one = AWAY_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("away-title");
        let core = away_core(&dir);
        *core.api.index.write().unwrap() = Some(Arc::new(crate::api::catalogue::Made::new(vec![]).index()));
        for key in ["own:big", "own:small"] {
            core.api.probes.lock().unwrap().insert(key.into(), json!({ "duration": 7200.0 }));
        }
        let ask = |bps: Option<u64>| crate::away::with_line_for_test("test-home", bps, || {
            install_home(&core, &dir);
            let (code, v) = core.api.handle(&core, &["title", "movie", "7"], &HashMap::new(), None).unwrap();
            assert_eq!(code, 200, "{v}");
            v
        });
        let slow = ask(Some(5_000_000));
        assert_eq!(slow["recommended"]["key"], "own:small", "the 1 GB copy fits 5 Mbit/s over two hours");
        assert_eq!(slow["recommended"]["play"]["mediaKey"], "own:small");
        for bps in [Some(50_000_000), None] {
            let got = ask(bps);
            assert_eq!(got["recommended"]["key"], "own:big", "{bps:?}");
            assert_eq!(got["recommended"]["play"]["mediaKey"], "own:big", "{bps:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Sources with no measured away line never scores the home copies; one with a slow line still does.
    #[test]
    fn sources_with_no_away_line_does_no_slow_line_work() {
        let _one = AWAY_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("away-idle");
        let core = away_core(&dir);
        *core.api.index.write().unwrap() = Some(Arc::new(crate::api::catalogue::Made::new(vec![]).index()));
        crate::away::with_line_for_test("test-home", None, || {
            install_home(&core, &dir);
            AWAY_HOMES.with(|c| c.set(0));
            let (code, v) = core.api.handle(&core, &["sources", "movie", "7"], &HashMap::new(), None).unwrap();
            assert_eq!(code, 200);
            assert!(v["sources"].as_array().is_some_and(|r| !r.is_empty()), "the fixture has sources");
            assert_eq!(AWAY_HOMES.with(|c| c.get()), 0, "sources with no away line scored home copies");
        });
        crate::away::with_line_for_test("test-home", Some(5_000_000), || {
            install_home(&core, &dir);
            let (code, _) = core.api.handle(&core, &["sources", "movie", "7"], &HashMap::new(), None).unwrap();
            assert_eq!(code, 200);
        });
        assert!(AWAY_HOMES.with(|c| c.get()) > 0, "a measured away line still scores the home copies");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_smaller_episode_keeps_the_newest_place_even_with_a_faster_line_elsewhere() {
        let _one = AWAY_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("away-episode");
        let core = away_core(&dir);
        let ix = crate::api::catalogue::Made::new(vec![]).index();
        let mut files = crate::media::Media::new(&dir.join("media")).list_full();
        for f in &mut files {
            f.kind = "episode".into();
            f.season = Some(1);
            f.episode = Some(2);
            core.api.probes.lock().unwrap().insert(format!("own:{}", f.id), json!({ "duration": 3600 }));
        }
        core.link.remember_position("main|own:small", json!({ "p": 300_000, "d": 3_600_000, "t": 1 }));
        core.link.remember_position("main|own:big", json!({ "p": 900_000, "d": 3_600_000, "t": 2 }));
        crate::away::with_line_for_test("other", Some(50_000_000), || {
            std::thread::scope(|scope| scope.spawn(|| {
                crate::away::with_line_for_test("test-home", Some(5_000_000), || {
                    core.api.remote_media.install_for_test(&core, files);
                    let v = core.api.title(&core, &ix, true, 7, SourcePolicy::default(), false);
                    assert_eq!(v["continuation"]["play"]["mediaKey"], "own:small");
                    assert_eq!(v["continuation"]["play"]["start"], 900_000);
                });
            }).join().unwrap());
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_addon_fallback_with_no_pick_row_scans_the_sources_once() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let base = local_server(&a, &b);
        let (core, dir) = core_at("one-scan", config(&base, &base));
        install_addon(&core, &base);
        cinemeta(&dir, 77, "tt77");
        *core.api.index.write().unwrap() = Some(Arc::new(crate::api::catalogue::Made::new(vec![]).index()));
        let addon_id = addons::short(&format!("{base}/k/manifest.json"));
        let key = format!("add|{addon_id}|movie:77|0.abc.def");
        SOURCE_SCANS.with(|c| c.set(0));
        let to = core.api.torrent_instead(&core, &key, "127.0.0.1").expect("the add-on falls back to a torrent");
        assert!(to.contains("/stream/"), "{to}");
        assert_eq!(SOURCE_SCANS.with(|c| c.get()), 1, "the fallback scanned the sources more than once");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
