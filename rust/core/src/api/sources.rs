//! Sources: every copy of one TMDB title (a film, or one episode of a show) that can be played or saved, whatever
//! it comes from, in one list every client draws the same way:
//!
//!  - "server": your own files on this PC (the library folders, and what the server has saved).
//!  - "playlist": the provider copies in the account's playlists.
//!  - "torrent": Prowlarr's releases, played and fetched through this PC's TorrServer.
//!
//! Each says what it is (version from the provider's tags, picture, HDR, size, seeders, and the probe when one has
//! been read), where it comes from, and what can be done with it: `stream`, `device` (download to the asking device,
//! through GET /api/direct?k=, which redirects to the file), `server` (POST /api/save: the server fetches it into
//! its library, and then it plays from there on every device). `home` marks a source only reachable through this
//! PC (your files and torrents): a phone away from home can't use it unless it reaches the server some other way.
//!
//!  - GET  /api/sources/<movie|show>/<tmdb>[?s=&e=][&torrents=1]: the list; `torrents=1` also searches Prowlarr
//!    (seconds the first time, kept 15 minutes), so a client asks twice: at once without, then with.
//!  - POST /api/save {"key", "tmdb", "show", "season", "episode"}: saves a source into the server's library.
//!  - GET  /api/saves: what the server is saving and has saved, with progress.
//!  - POST /api/saves/<id>/remove: cancels or deletes one.

use super::*;
use jasktv_engine::release::Release;

/// A torrent the last search found, by its key ("tor:<hash or n>"): its link and name for TorrServer.
#[derive(Clone)]
pub(super) struct Torrent { pub link: String, pub name: String, pub season: u32, pub episode: u32 }

/// "4K HDR" etc. from a release or file name, with its rank for sorting (4 = 4K … 1 = SD).
fn picture(name: &str) -> (u8, String) {
    let r = Release { name: name.to_string(), indexer: String::new(), size: 0, seeders: 0, hash: String::new(), link: String::new() };
    (r.resolution(), r.label())
}

fn rank_quality(q: i32) -> u8 { match q { q if q >= 400 => 4, q if q >= 300 => 3, q if q >= 200 => 2, q if q > 0 => 1, _ => 0 } }

impl Api {
    pub(super) fn sources(&self, core: &Core, ix: &Index, show: bool, tmdb: i64, at: Option<(i64, i64)>, torrents: bool, policy: SourcePolicy) -> Value {
        let positions = self.positions(core);
        let probes = self.probes.lock().unwrap().clone();
        let mut out: Vec<Value> = Vec::new();
        let row = |key: &str, origin: &str, from: String, version: String, res: u8, size: Option<u64>| {
            json!({ "key": key, "origin": origin, "from": from, "version": version, "res": res, "size": size,
                "position": positions.get(key), "probe": probes.get(key),
                "stream": true, "device": true, "server": origin != "server", "home": origin != "playlist" })
        };
        let matches = |s: Option<i64>, e: Option<i64>| at.is_none_or(|(ws, we)| s == Some(ws) && e == Some(we));

        // Your files.
        {
            for f in media_files(core) {
                if f.tmdb != Some(tmdb) || (f.kind == "episode") != show { continue; }
                if !matches(f.season.map(i64::from), f.episode.map(i64::from)) { continue; }
                let name = f.path.rsplit(['\\', '/']).next().unwrap_or("").to_string();
                let (res, label) = picture(&name);
                let mut r = row(&format!("own:{}", f.id), "server", "Your server".into(), if label.is_empty() { "Your file".into() } else { label }, res, Some(f.size));
                r["file"] = json!(name);
                r["container"] = json!(name.rsplit('.').next().unwrap_or("").to_uppercase());
                out.push(r);
            }
        }

        // The playlists' copies.
        if !show {
            if let Some(copies) = ix.films.get(&tmdb) {
                let mut cs: Vec<&FilmCopy> = copies.iter().collect();
                cs.sort_by_key(|c| {
                    let key = format!("movie|{}|{}", ix.logins[c.login].uid, c.stream);
                    (policy.rank(&c.name, c.quality as i64, probes.get(&key)), -c.added)
                });
                for c in cs {
                    let l = &ix.logins[c.login];
                    let key = format!("movie|{}|{}", l.uid, c.stream);
                    let mut r = row(&key, "playlist", l.name.clone(), version_label(&c.name, quality_label(c.quality)).0, rank_quality(c.quality), None);
                    r["file"] = json!(c.name);
                    r["quality"] = json!(c.quality);
                    r["container"] = json!(c.ext.to_uppercase());
                    r["added"] = json!(c.added);
                    out.push(r);
                }
            }
        } else if let Some((s, e)) = at {
            // Every playlist that has the show, best first (each a series of its own on the provider).
            let mut copies: Vec<&ShowCopy> = ix.shows.get(&tmdb).map(|c| c.iter().collect()).unwrap_or_default();
            copies.sort_by_key(|c| {
                let name = ix.by_series.get(&(c.login, c.series.clone())).map(|(_, n, _)| n.as_str()).unwrap_or("");
                (policy.rank(name, c.quality as i64, None), -c.added)
            });
            for (batch_index, batch) in copies.chunks(4).enumerate() {
                let versions = std::thread::scope(|scope| {
                    let jobs: Vec<_> = batch.iter().map(|c| scope.spawn(|| {
                        let episodes = if torrents || batch_index == 0 {
                            self.provider_episodes(core, ix, c.login, &c.series, &positions)
                        } else {
                            self.provider_episodes_cached(core, ix, c.login, &c.series, &positions)
                        };
                        (*c, episodes)
                    })).collect();
                    jobs.into_iter().filter_map(|job| job.join().ok()).collect::<Vec<_>>()
                });
                for (c, episodes) in versions {
                    let l = &ix.logins[c.login];
                    let name = ix.by_series.get(&(c.login, c.series.clone())).map(|(_, n, _)| n.clone()).unwrap_or_default();
                    for ep in episodes {
                        if ep["season"].as_i64() != Some(s) || ep["episode"].as_i64() != Some(e) { continue; }
                        let key = ep["mediaKey"].as_str().unwrap_or("");
                        let mut r = row(key, "playlist", l.name.clone(), version_label(&name, quality_label(c.quality)).0, rank_quality(c.quality), None);
                        r["file"] = json!(name);
                        r["quality"] = json!(c.quality);
                        if r["probe"].is_null() && ep["probe"].is_object() { r["probe"] = ep["probe"].clone(); }
                        r["added"] = ep["added"].clone();
                        out.push(r);
                    }
                }
            }
        }

        // The playlists' file sizes, with the torrents (a request to the provider each, together, kept).
        if torrents {
            let missing: Vec<String> = out.iter().filter(|r| r["origin"] == "playlist" && r["size"].is_null())
                .filter_map(|r| r["key"].as_str().map(String::from)).filter(|k| !self.sizes.lock().unwrap().contains_key(k)).take(8).collect();
            // Four at a time: providers cap how many connections an account may hold.
            for batch in missing.chunks(4) {
                std::thread::scope(|scope| for key in batch {
                    scope.spawn(move || if let Some(n) = self.source(core, ix, key).and_then(|(u, a)| self.size_of(&u, a.as_deref())) {
                        self.sizes.lock().unwrap().insert(key.clone(), n);
                    });
                });
            }
        }
        let sizes = self.sizes.lock().unwrap().clone();
        for r in out.iter_mut().filter(|r| r["size"].is_null()) {
            if let Some(n) = r["key"].as_str().and_then(|k| sizes.get(k)) { r["size"] = json!(n); }
        }

        // Prowlarr's torrents, asked for separately: the search takes seconds.
        let mut searched = "off";
        if core.search.can_search() {
            searched = "not asked";
            if torrents {
                searched = "done";
                let imdb = details(core, show, tmdb).and_then(|d| d["imdb"].as_str().map(String::from));
                if let Some(imdb) = imdb {
                    let (s, e) = at.map(|(s, e)| (s.max(0) as u32, e.max(0) as u32)).unwrap_or((0, 0));
                    let found = core.search.releases(if show { "series" } else { "movie" }, &imdb, s, e);
                    let mut known = self.torrents.lock().unwrap();
                    if known.len() > 4000 { known.clear(); }
                    for (n, t) in found.iter().enumerate() {
                        let id = if t.hash.is_empty() { format!("{imdb}-{s}-{e}-{n}") } else { t.hash.clone() };
                        let key = if s > 0 { format!("tor:{id}:{s}:{e}") } else { format!("tor:{id}") };
                        known.insert(key.clone(), Torrent { link: t.link.clone(), name: t.name.clone(), season: s, episode: e });
                        let (res, label) = picture(&t.name);
                        let mut r = row(&key, "torrent", t.indexer.clone(), label, res, (t.size > 0).then_some(t.size));
                        r["file"] = json!(t.name);
                        r["seeders"] = json!(t.seeders);
                        r["pack"] = json!(s > 0 && !jasktv_engine::release::is_episode_file(&t.name, s, e));
                        out.push(r);
                    }
                }
            }
        }

        // What the server is saving of this title.
        let saving: Vec<Value> = core.library.as_ref().map(|l| l.list()["items"].as_array().cloned().unwrap_or_default()).unwrap_or_default()
            .into_iter().filter(|i| i["tmdb"].as_i64() == Some(tmdb) && i["state"] != "done"
                && at.is_none_or(|(s, e)| i["season"].as_i64() == Some(s) && i["episode"].as_i64() == Some(e))).collect();
        for r in &mut out {
            let name = r["file"].as_str().unwrap_or("");
            let hint = r["quality"].as_i64().unwrap_or(0);
            let height = source_policy::resolution(name, hint, r.get("probe"));
            r["resolution"] = json!(height);
            r["verified"] = json!(r["probe"]["metadataOrigin"] != "provider" &&
                (r["probe"]["width"].as_i64().is_some() || r["probe"]["height"].as_i64().is_some()));
        }
        // Recommended is the copy Play would actually pick for this episode: the user's set
        // source if there is one, else the one carrying an unfinished position (the resume copy,
        // most recent activity first), else the policy's best. A fresh rank-only pick here is how
        // the badge ended up on a 1080p copy while the title page's Play resumed the 4K one.
        let pref = pref_value(core, show, tmdb, at);
        let preferred = pref.as_ref().and_then(|p| out.iter()
            .find(|r| r["origin"] != "torrent" && pref_matches(p, r["key"].as_str().unwrap_or("")))
            .and_then(|r| r["key"].as_str()).map(str::to_owned));
        let resumed = out.iter().filter(|r| r["origin"] != "torrent" && meaningful(&r["position"]) && !finished(&r["position"]))
            .max_by_key(|r| r["position"]["t"].as_i64().unwrap_or(0))
            .and_then(|r| r["key"].as_str()).map(str::to_owned);
        let recommended = preferred.clone().or(resumed).or_else(|| out.iter().filter(|r| r["origin"] != "torrent").min_by_key(|r| policy.rank_row(r))
            .and_then(|r| r["key"].as_str()).map(str::to_owned));
        for r in &mut out {
            r["recommended"] = json!(recommended.as_deref().is_some_and(|k| r["key"] == k));
            r["preferred"] = json!(preferred.as_deref().is_some_and(|k| r["key"] == k));
        }
        out.sort_by_key(|r| (match r["origin"].as_str() { Some("server") => 0, Some("playlist") => 1, _ => 2 }, policy.rank_row(r)));
        json!({ "sources": out, "torrents": searched, "saving": saving, "targetHeight": policy.height })
    }

    /// A file's size from a one-byte range request ("Content-Range: bytes 0-0/123456"), within 5 seconds.
    fn size_of(&self, input: &str, agent: Option<&str>) -> Option<u64> {
        let url = self.redirected(input, agent);
        let mut b = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(3)).timeout(Duration::from_secs(5));
        if let Some(a) = agent { b = b.user_agent(a); }
        let r = b.build().get(&url).set("Range", "bytes=0-0").call().ok()?;
        r.header("Content-Range").and_then(|c| c.rsplit('/').next()).and_then(|n| n.trim().parse().ok())
            .or_else(|| (r.status() == 200).then(|| r.header("Content-Length").and_then(|n| n.parse().ok())).flatten())
    }

    /// Where a torrent key's file streams from, through TorrServer on `host` (the address the asker reached this PC
    /// on; 127.0.0.1 for the server's own use).
    pub(super) fn torrent_url(&self, core: &Core, key: &str, host: &str) -> Option<String> {
        let t = self.torrents.lock().unwrap().get(key).cloned()?;
        let mut q = HashMap::new();
        q.insert("link".to_string(), t.link);
        q.insert("name".to_string(), t.name);
        if t.season > 0 { q.insert("s".into(), t.season.to_string()); q.insert("e".into(), t.episode.to_string()); }
        core.search.play(&q, host).map_err(|(_, e)| eprintln!("torrent {key}: {e}")).ok()
    }

    /// POST /api/save: the server fetches a source into its library. Returns the library item's id.
    pub(super) fn save(&self, core: &Core, ix: &Index, v: &Value) -> Result<String, String> {
        let library = core.library.as_ref().ok_or("this server has no library")?;
        let key = v["key"].as_str().ok_or("no key")?;
        if key.starts_with("own:") { return Err("that's already on the server".into()); }
        let url = if key.starts_with("tor:") { self.torrent_url(core, key, "127.0.0.1").ok_or("TorrServer couldn't open that torrent")? }
            else { self.source(core, ix, key).map(|(u, _)| u).ok_or("can't find that copy")? };
        let show = v["show"].as_bool().unwrap_or(false);
        let tmdb = v["tmdb"].as_i64().ok_or("no tmdb")?;
        let info = if show { ix.tv.get(&tmdb) } else { ix.movies.get(&tmdb) };
        let d = details(core, show, tmdb);
        let title = info.map(|i| i.title.clone()).or_else(|| d.as_ref().and_then(|d| d["title"].as_str().map(String::from))).ok_or("unknown title")?;
        let (season, episode) = (v["season"].as_i64(), v["episode"].as_i64());
        let label = v["version"].as_str().unwrap_or("").to_string();
        library.add(&json!({ "kind": if show { "episode" } else { "movie" }, "tmdb": tmdb, "title": title,
            "year": info.and_then(|i| i.year), "season": season, "episode": episode, "episode_title": v["episodeTitle"],
            "label": label, "poster": info.and_then(|i| i.poster.clone()), "url": url }))
    }
}
