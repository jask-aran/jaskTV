//! What TMDB would answer, made from Cinemeta: Stremio's own metadata add-on, which needs no key. For someone who has
//! Stremio add-ons and no TMDB key, so the rest of core asks as it always does.
//!
//! Its titles go by IMDb id and most say their TMDB id too. Which is which is kept in "cinemeta-ids.json", since a title
//! can only be asked for by the first. It has no cast photos, reviews, collections or recommendations.

use super::{Meta, DAY};
use serde_json::{json, Value};
use std::collections::HashMap;

const BASE: &str = "https://v3-cinemeta.strem.io";
/// Titles in one page of a list.
const PAGE: usize = 50;
/// How many of a search's finds are looked up: they come without their TMDB ids.
const FOUND: usize = 12;

type Ids = HashMap<String, String>;

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn date(v: &Value) -> Option<&str> {
    v.as_str().and_then(|d| d.get(..10))
}

fn known(m: &Value) -> Option<(i64, &str)> {
    let id = number(&m["moviedb_id"]).map(|n| n as i64).filter(|n| *n > 0)?;
    Some((id, m["imdb_id"].as_str().or(m["id"].as_str()).filter(|i| i.starts_with("tt"))?))
}

/// One title as TMDB lists it.
fn listed(m: &Value, show: bool) -> Option<Value> {
    let (id, _) = known(m)?;
    let poster = m["poster"].as_str().map(|p| p.replace("/poster/small/", "/poster/medium/"));
    // "2011–2019" for a show.
    let day = date(&m["released"]).map(String::from).or_else(|| m["releaseInfo"].as_str()?.get(..4).map(|y| format!("{y}-01-01")));
    let (name, released) = if show { ("name", "first_air_date") } else { ("title", "release_date") };
    let mut out = json!({ "id": id, "poster_path": poster, "backdrop_path": m["background"], "overview": m["description"], "vote_average": number(&m["imdbRating"]), "adult": false });
    out[name] = m["name"].clone();
    out[released] = json!(day);
    Some(out)
}

fn episodes(m: &Value, season: i64) -> Value {
    let mut all: Vec<Value> = m["videos"].as_array().into_iter().flatten().filter(|v| v["season"].as_i64() == Some(season)).filter_map(|v| {
        Some(json!({ "episode_number": v["episode"].as_i64().or(v["number"].as_i64())?, "season_number": season, "name": v["name"], "overview": v["overview"],
            "still_path": v["thumbnail"], "air_date": date(&v["released"]).or(date(&v["firstAired"])), "runtime": null }))
    }).collect();
    all.sort_by_key(|e| e["episode_number"].as_i64());
    json!({ "season_number": season, "episodes": all })
}

/// A title's page as TMDB has it, with the parts `query` asks to have added.
fn title(m: &Value, show: bool, id: i64, query: &str, now: &str) -> Value {
    let mut out = listed(&json!({ "moviedb_id": id, "imdb_id": "tt", "name": m["name"], "poster": m["poster"], "background": m["background"], "description": m["description"],
        "imdbRating": m["imdbRating"], "released": m["released"], "releaseInfo": m["releaseInfo"] }), show).unwrap_or_default();
    let minutes = m["runtime"].as_str().and_then(|r| r.split_whitespace().next()?.parse::<i64>().ok());
    let genres: Vec<Value> = m["genres"].as_array().or(m["genre"].as_array()).into_iter().flatten().map(|g| json!({ "name": g })).collect();
    out["genres"] = json!(genres);
    out["images"] = images(m);
    out["imdb_id"] = m["imdb_id"].clone();
    out["rated_by"] = json!("IMDb");
    out["external_ids"] = json!({ "imdb_id": m["imdb_id"] });
    if !show {
        out["runtime"] = json!(minutes);
        return out;
    }
    let videos = || m["videos"].as_array().into_iter().flatten();
    out["episode_run_time"] = json!(minutes.into_iter().collect::<Vec<_>>());
    let seasons = videos().filter_map(|v| v["season"].as_i64()).max().unwrap_or(0);
    out["number_of_seasons"] = json!(seasons);
    out["seasons"] = json!((1..=seasons).map(|n| json!({ "season_number": n })).collect::<Vec<_>>());
    out["status"] = json!(match m["status"].as_str() { Some("Continuing") => "Returning Series", Some(s) => s, None => "" });
    let next = videos().filter(|v| v["season"].as_i64().is_some_and(|s| s > 0) && date(&v["released"]).is_some_and(|d| d >= now)).min_by_key(|v| date(&v["released"]).map(String::from));
    if let Some(v) = next {
        out["next_episode_to_air"] = json!({ "season_number": v["season"], "episode_number": v["episode"], "air_date": date(&v["released"]) });
    }
    for part in query.split('&').filter_map(|p| p.strip_prefix("append_to_response=")).flat_map(|p| p.split(',')) {
        if let Some(n) = part.strip_prefix("season/").and_then(|n| n.parse().ok()) {
            out[part] = episodes(m, n);
        }
    }
    out
}

fn meta_path(show: bool, imdb: &str) -> String {
    format!("meta/{}/{imdb}.json", if show { "series" } else { "movie" })
}

fn images(m: &Value) -> Value {
    let logo: Vec<Value> = m["logo"].as_str().map(|l| json!({ "file_path": l, "iso_639_1": "en", "vote_average": 1.0 })).into_iter().collect();
    json!({ "logos": logo, "backdrops": [] })
}

/// A day as "2026-12-27", so many days from today.
fn day(ahead: i64) -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86_400) + ahead;
    let (y, m, d) = jasktv_engine::live::events::date(days);
    format!("{y}-{m:02}-{d:02}")
}

impl Meta {
    /// As [`Meta::tmdb`], for the paths core asks for. None for what Cinemeta has nothing for.
    pub fn cinemeta(&self, path: &str, query: &str) -> Option<Value> {
        let parts: Vec<&str> = path.split('/').collect();
        let show = parts.contains(&"tv");
        let kind = if show { "series" } else { "movie" };
        let page = query.split('&').find_map(|p| p.strip_prefix("page=")?.parse::<usize>().ok()).unwrap_or(1).max(1);
        let skip = (page - 1) * PAGE;
        match parts.as_slice() {
            ["trending", _, _] | [_, "popular"] => self.list(show, &format!("catalog/{kind}/top{}.json", if skip > 0 { format!("/skip={skip}") } else { String::new() })),
            [_, "now_playing" | "on_the_air"] => {
                let year = day(0)[..4].to_string();
                self.list(show, &format!("catalog/{kind}/year/genre={year}{}.json", if skip > 0 { format!("&skip={skip}") } else { String::new() }))
            }
            ["search", _] => {
                // Escaped as it is.
                let words = query.split('&').find_map(|p| p.strip_prefix("query="))?;
                self.found(show, &format!("catalog/{kind}/top/search={words}.json"))
            }
            [_, id] => Some(title(&self.meta_of(show, id)?, show, id.parse().ok()?, query, &day(0))),
            [_, id, "season", n] => Some(episodes(&self.meta_of(show, id)?, n.parse().ok()?)),
            [_, id, "external_ids"] => Some(json!({ "imdb_id": self.meta_of(show, id)?["imdb_id"] })),
            [_, id, "images"] => Some(images(&self.meta_of(show, id)?)),
            _ => None,
        }
    }

    /// Whether a title's page can be made without waiting: it is kept here, or Cinemeta isn't asked, its id not being known.
    pub fn has_cinemeta(&self, show: bool, id: i64) -> bool {
        let Some(imdb) = self.cinemeta_ids().remove(&format!("{}:{id}", if show { "show" } else { "movie" })) else { return true };
        self.file(&format!("cinemeta {}", meta_path(show, &imdb))).exists()
    }

    fn cinemeta_file(&self) -> std::path::PathBuf {
        self.dir.join("cinemeta-ids.json")
    }

    fn cinemeta_ids(&self) -> Ids {
        std::fs::read(self.cinemeta_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Keeps which IMDb id each of these goes by.
    fn learn<'a>(&self, show: bool, all: impl Iterator<Item = &'a Value>) {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap();
        let mut ids = self.cinemeta_ids();
        let before = ids.len();
        for (id, imdb) in all.filter_map(known) {
            ids.entry(format!("{}:{id}", if show { "show" } else { "movie" })).or_insert_with(|| imdb.to_string());
        }
        if ids.len() == before {
            return;
        }
        let (file, tmp) = (self.cinemeta_file(), self.dir.join("cinemeta-ids.tmp"));
        if serde_json::to_vec(&ids).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
            let _ = std::fs::rename(&tmp, file);
        }
    }

    fn cinemeta_get(&self, path: &str, keep: u64) -> Option<Value> {
        serde_json::from_slice(&self.cached(&format!("cinemeta {path}"), keep, &format!("{BASE}/{path}"))?).ok()
    }

    fn list(&self, show: bool, path: &str) -> Option<Value> {
        let v = self.cinemeta_get(path, DAY)?;
        let all = v["metas"].as_array()?;
        self.learn(show, all.iter());
        Some(json!({ "results": all.iter().filter_map(|m| listed(m, show)).collect::<Vec<_>>() }))
    }

    fn found(&self, show: bool, path: &str) -> Option<Value> {
        let v = self.cinemeta_get(path, DAY)?;
        let ids: Vec<&str> = v["metas"].as_array()?.iter().filter_map(|m| m["id"].as_str()).filter(|i| i.starts_with("tt")).take(FOUND).collect();
        let whole: Vec<Value> = std::thread::scope(|scope| {
            let jobs: Vec<_> = ids.iter().map(|id| scope.spawn(move || self.meta_by(show, id))).collect();
            jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
        });
        self.learn(show, whole.iter());
        Some(json!({ "results": whole.iter().filter_map(|m| listed(m, show)).collect::<Vec<_>>() }))
    }

    fn meta_of(&self, show: bool, id: &str) -> Option<Value> {
        let imdb = self.cinemeta_ids().remove(&format!("{}:{id}", if show { "show" } else { "movie" }))?;
        self.meta_by(show, &imdb)
    }

    fn meta_by(&self, show: bool, imdb: &str) -> Option<Value> {
        if !imdb.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let mut v = self.cinemeta_get(&meta_path(show, imdb), 3 * DAY)?;
        Some(v["meta"].take()).filter(Value::is_object)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_show_reads_as_tmdbs() {
        let m = json!({ "imdb_id": "tt1", "moviedb_id": "1399", "name": "A Show", "poster": "https://i.example/poster/small/tt1/img", "background": "https://i.example/b", "description": "What happens.",
            "imdbRating": "9.2", "released": "2011-04-17T00:00:00.000Z", "releaseInfo": "2011–2019", "runtime": "57 min", "status": "Continuing", "genres": ["Drama"], "logo": "https://i.example/l",
            "videos": [{ "season": 0, "episode": 1, "name": "Extra", "released": "2010-01-01T00:00:00.000Z" }, { "season": 1, "episode": 2, "name": "Two", "released": "2030-01-08T00:00:00.000Z" },
                { "season": 1, "episode": 1, "name": "One", "released": "2011-04-17T00:00:00.000Z", "thumbnail": "https://i.example/1" }] });
        assert_eq!(known(&m), Some((1399, "tt1")));
        let l = listed(&m, true).unwrap();
        assert_eq!((l["id"].as_i64(), l["name"].as_str(), l["first_air_date"].as_str(), l["vote_average"].as_f64()), (Some(1399), Some("A Show"), Some("2011-04-17"), Some(9.2)));
        assert!(l["poster_path"].as_str().unwrap().contains("/poster/medium/"));
        let t = title(&m, true, 1399, "append_to_response=external_ids,season/1&x=1", "2026-12-27");
        assert_eq!((t["number_of_seasons"].as_i64(), t["episode_run_time"][0].as_i64(), t["external_ids"]["imdb_id"].as_str(), t["status"].as_str()), (Some(1), Some(57), Some("tt1"), Some("Returning Series")));
        assert_eq!(t["rated_by"], "IMDb");
        assert_eq!(t["season/1"]["episodes"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect::<Vec<_>>(), ["One", "Two"]);
        assert_eq!(t["next_episode_to_air"]["episode_number"], 2);
        assert!(listed(&json!({ "imdb_id": "tt2", "name": "No id of TMDB's" }), false).is_none());
    }
}
