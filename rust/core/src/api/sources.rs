//! Sources: every copy of one TMDB title (a film, or one episode of a show) that can be played or saved, whatever
//! it comes from, in one list every client draws the same way:
//!
//!  - "server": your own files on this PC (the library folders, and what the server has saved).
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
//!    copy; each carries a stable `id` — "server", "jellyfin", "pl:<uid>:<series>") and per-episode availability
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
use crate::search::Named;
use jasktv_engine::release::Release;
use std::collections::BTreeMap;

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
    ) -> Value {
        let positions = self.positions(core);
        self.recall(ix, show, tmdb);
        let policy = policy.of(ix, show, tmdb);
        let probes = self.probes.lock().unwrap().clone();
        let mut out: Vec<Value> = Vec::new();
        let row = |key: &str,
                   origin: &str,
                   from: String,
                   version: String,
                   res: u8,
                   size: Option<u64>| {
            json!({ "key": key, "origin": origin, "from": from, "version": version, "res": res, "size": size,
                "position": positions.get(key), "probe": probes.get(key),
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
                let jellyfin = f.id.starts_with("jf-");
                let mut r = row(
                    &format!("own:{}", f.id),
                    if jellyfin { "jellyfin" } else { "server" },
                    if jellyfin { "Jellyfin" } else { "Your server" }.into(),
                    if label.is_empty() {
                        "Your file".into()
                    } else {
                        label
                    },
                    res,
                    Some(f.size),
                );
                if jellyfin {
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
                cs.sort_by_key(|c| {
                    let key = format!("movie|{}|{}", ix.logins[c.login].uid, c.stream);
                    (
                        policy.rank(&c.name, c.quality as i64, probes.get(&key)),
                        -c.added,
                    )
                });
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
            let missing: Vec<String> = out
                .iter()
                .filter(|r| r["origin"] == "playlist" && r["size"].is_null())
                .filter_map(|r| r["key"].as_str().map(String::from))
                .filter(|k| !self.sizes.lock().unwrap().contains_key(k))
                .take(32)
                .collect();
            self.measure(core, ix, missing);
        }
        let sizes = self.sizes.lock().unwrap().clone();
        for r in out.iter_mut().filter(|r| r["size"].is_null()) {
            if let Some(n) = r["key"].as_str().and_then(|k| sizes.get(k)) {
                r["size"] = json!(n);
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
                let about = details(core, show, tmdb);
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
            let minutes = details(core, show, tmdb).and_then(|d| d["runtime"].as_f64()).filter(|m| *m > 4.0);
            let seconds = minutes.unwrap_or(if show { 45.0 } else { 110.0 }) * 60.0;
            let failed = self.failed_torrents.lock().unwrap().clone();
            torrent_health::judge(&mut out, Some(seconds), &failed, &|r| { let (lang, tier, distance, ..) = policy.rank_row(r); (lang, tier, distance) });
        }
        // Recommended is the copy Play would actually pick for this episode: the user's set
        // source if there is one, else the one carrying the most recent meaningful position (the
        // resume copy, finished or not: finished positions are meaningful, and the copy an episode
        // was last played on is still the one its tile and Play use), else the policy's best. A
        // fresh rank-only pick here is how the badge ended up on a 1080p copy while the title
        // page's Play resumed the 4K one.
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
        let recommended = preferred.clone().or(resumed).or_else(|| {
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
        out.sort_by_key(|r| {
            (
                match r["origin"].as_str() {
                    Some("server" | "jellyfin") => 0,
                    Some("playlist") => 1,
                    Some("addon") => 2,
                    _ => 3,
                },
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
            server: usize,
            jellyfin: usize,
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
        let probes = self.probes.lock().unwrap().clone();
        let sizes = self.sizes.lock().unwrap().clone();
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
        for jellyfin in [false, true] {
            let files: Vec<&crate::media::MediaFile> = own
                .iter()
                .filter(|f| f.id.starts_with("jf-") == jellyfin)
                .collect();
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
                    if jellyfin {
                        ep.jellyfin += 1;
                    } else {
                        ep.server += 1;
                    }
                    ep.best = ep.best.max(res);
                    take(&mut ep.name, f.ep_title.clone());
                    take(&mut ep.still, f.still.clone());
                    take(&mut ep.overview, f.ep_overview.clone());
                    let key = format!("own:{}", f.id);
                    prefer_position(&mut ep.position, positions.get(&key));
                    let origin = if jellyfin { "jellyfin" } else { "server" };
                    ep.cands.push(Cand { key: key.clone(), origin, from: if jellyfin { "Jellyfin".into() } else { "Your server".into() },
                        version, resolution: res, size: f.size, estimated: false,
                        episode_title: f.ep_title.clone().filter(|t| !t.is_empty()),
                        row: json!({ "key": key, "origin": origin, "quality": 0, "probe": probes.get(&key), "file": name, "added": f.added, "position": positions.get(&key) }),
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
            summaries.push(json!({ "id": if jellyfin { "jellyfin" } else { "server" }, "origin": if jellyfin { "jellyfin" } else { "server" }, "from": if jellyfin { "Jellyfin" } else { "Your server" },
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
                    let (size, estimated) = playlist_file_size(&sizes, key, e.get("probe"));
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
            let row = json!({ "season": season, "episode": episode, "name": ep.name, "still": ep.still, "overview": ep.overview,
                "sources": ep.server + ep.jellyfin + ep.playlist, "bestResolution": ep.best,
                "origins": { "server": ep.server, "jellyfin": ep.jellyfin, "playlist": ep.playlist },
                "position": ep.position, "watched": watched, "default": default });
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

        // Your files this season: one source per origin (server, then Jellyfin).
        let own: Vec<_> = media_files(core)
            .into_iter()
            .filter(|f| {
                f.tmdb == Some(tmdb) && f.kind == "episode" && f.season == Some(season as i32)
            })
            .collect();
        for jellyfin in [false, true] {
            let mut files: Vec<&crate::media::MediaFile> = own
                .iter()
                .filter(|f| f.id.starts_with("jf-") == jellyfin && f.episode.is_some())
                .collect();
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
            summaries.push(json!({ "id": if jellyfin { "jellyfin" } else { "server" }, "origin": if jellyfin { "jellyfin" } else { "server" },
                "from": if jellyfin { "Jellyfin" } else { "Your server" }, "version": version, "quality": rank_of(resolution),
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
        let cached = self.sizes.lock().unwrap().clone();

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
                let (size, estimated) = playlist_file_size(&cached, &key, e.get("probe"));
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
        let found = |of: &dyn Fn(&Value) -> bool| {
            let ix = self.index()?;
            let list = self.sources(core, &ix, title.show, title.tmdb, title.at, true, true, SourcePolicy::default());
            let key = list["sources"].as_array()?.iter().find(|r| of(r))?["key"].as_str()?.to_string();
            held(&key)
        };
        let known = held(key);
        let fails = |t: &Torrent| { self.failed_torrents.lock().unwrap().insert(t.hash.clone(), Instant::now()); };
        let best = || found(&|r| r["pick"] == true);
        let (t, to) = match known.or_else(by_hash).or_else(|| if hash.is_empty() { best() } else { found(&|r| r["hash"] == hash) }) {
            Some(t) => match open(&t) {
                Ok(to) => (t, to),
                // Not a season's: another has this episode.
                Err(()) if after => { if hash.is_empty() { fails(&t); } let t = best()?; let to = open(&t).map_err(|()| fails(&t)).ok()?; (t, to) }
                Err(()) => { fails(&t); return None; }
            },
            None => return None,
        };
        self.opened_torrent(core, key, t);
        // Core's own use of it needs the whole address.
        Some(if host == "127.0.0.1" && to.starts_with('/') { format!("{}{to}", core.link.local_url()) } else { to })
    }

    /// For a title the add-ons have no link for but do have torrents of, or whose links wouldn't play: the best torrent, as Play
    /// takes the best of any other source.
    pub(super) fn torrent_instead(&self, core: &Core, key: &str, host: &str) -> Option<String> {
        let title = addons::Key::parse(key)?;
        if !core.search.can_play() || !self.addons.has_torrents(core, &title) { return None; }
        self.torrent_url(core, &title.best_torrent().text(), host)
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
        let file = core.api.dir.join(OPENED);
        let tmp = file.with_extension("json.tmp");
        if serde_json::to_vec(&*all).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
            if let Err(e) = std::fs::rename(&tmp, &file) { eprintln!("torrents: not kept for the next start: {e}"); }
        }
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
