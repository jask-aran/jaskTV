//! What AniList adds to an anime's title page, as an answer of its own, asked for once the page is up:
//!
//!     GET /api/anime/<movie|show>/<tmdb id>
//!
//!  - `{}`: not an anime, or none AniList and TMDB can be told to share.
//!  - `{"later": 45}`: AniList can't be asked now (its limit, or no internet). Ask again in so many seconds, or don't.
//!  - else `names`, `studio`, `score`, `link`, `next`, `parts`, `before`, `after`: see `answer`.
//!
//! What is around a title is a handful of questions: its own parts first, then what they're joined to, step by step.
use super::{day, kept, names, near, tmdb_day, Anime, Later, Row, DAY, FIELDS};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Titles around one: One Piece has over forty films and specials.
const MOST: usize = 90;
const STEPS: usize = 6;

impl Anime {
    /// `details`: TMDB's title page, which says how many episodes its seasons have.
    pub fn page(self: &Arc<Self>, show: bool, tmdb: i64, details: impl Fn() -> Option<Value>) -> Value {
        if tmdb <= 0 { return json!({}); }
        let Some(own) = self.list.rows(|r| r.show == show && r.tmdb == tmdb) else { return json!({ "later": 600 }) };
        let title = details();
        let mut seeds: Vec<i64> = own.iter().map(|r| r.anilist).collect();
        if seeds.is_empty() {
            match title.as_ref().map(|t| self.by_name(show, t)) {
                Some(Ok(Some(id))) => seeds.push(id),
                Some(Err(Later { seconds: s, .. })) => return json!({ "later": s }),
                _ => return json!({}),
            }
        }
        let family = match self.family(show, tmdb, seeds.clone()) {
            Ok(f) => f,
            Err(Later { seconds: s, .. }) => return json!({ "later": s }),
        };
        let all = family.as_array().map(Vec::as_slice).unwrap_or_default();
        let ids: HashSet<i64> = all.iter().filter_map(|m| m["id"].as_i64()).collect();
        let mut rows: HashMap<i64, Row> = self.list.rows(|r| ids.contains(&r.anilist)).unwrap_or_default().into_iter().map(|r| (r.anilist, r)).collect();
        for r in own { rows.insert(r.anilist, r); }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        answer(all, &seeds, &rows, title.as_ref(), now)
    }

    /// Whether the list has it, so that nothing but numbers is asked about it.
    pub fn listed(&self, show: bool, tmdb: i64) -> bool { self.list.rows(|r| r.show == show && r.tmdb == tmdb).is_some_and(|r| !r.is_empty()) }

    /// An anime the list hasn't: AniList's title of just that name and year.
    fn by_name(&self, show: bool, t: &Value) -> Result<Option<i64>, Later> {
        let drawn = t["genres"].as_array().is_some_and(|g| g.iter().any(|g| g["id"] == 16));
        if !drawn || !matches!(t["original_language"].as_str(), Some("ja" | "zh" | "cn" | "ko")) { return Ok(None); }
        let (own, name, dated) = if show { ("original_name", "name", "first_air_date") } else { ("original_title", "title", "release_date") };
        let Some(year) = t[dated].as_str().and_then(|d| d.get(..4)?.parse().ok()) else { return Ok(None) };
        let mut asked: Vec<String> = [&t[own], &t[name]].iter().filter_map(|n| n.as_str().map(String::from)).collect();
        asked.dedup();
        let found = self.found(&asked)?;
        let all: Vec<Value> = asked.iter().filter_map(|n| found.get(n)).flatten().cloned().collect();
        Ok(names::agreed(&names::Sought { names: &asked, film: !show, year: Some(year) }, &all).filter(|(_, _, proper)| *proper).and_then(|(m, ..)| m["id"].as_i64()))
    }

    pub(super) fn family_file(&self, show: bool, tmdb: i64) -> std::path::PathBuf { self.dir.join(format!("family-{}-{tmdb}.json", if show { "show" } else { "movie" })) }

    /// A title's own parts and all they're joined to. An old answer is given at once and asked for again behind it.
    fn family(self: &Arc<Self>, show: bool, tmdb: i64, seeds: Vec<i64>) -> Result<Value, Later> {
        let file = self.family_file(show, tmdb);
        let held = || kept(&file).filter(|(v, _)| seeds.iter().all(|s| v["seeds"].as_array().is_some_and(|a| a.contains(&json!(s)))));
        if let Some((mut v, age)) = held() {
            if stale(&v["all"], age) && self.again.lock().unwrap().insert(file.clone()) {
                let (own, file) = (self.clone(), file.clone());
                let _ = std::thread::Builder::new().name("jasktv-anime".into()).spawn(move || {
                    if let Ok(all) = own.gather(&seeds) { own.keep(&file, &json!({ "seeds": seeds, "all": all })); }
                    own.again.lock().unwrap().remove(&file);
                });
            }
            return Ok(v["all"].take());
        }
        let _one = self.making.lock().unwrap();
        if let Some((mut v, _)) = held() { return Ok(v["all"].take()); }
        let all = self.gather(&seeds)?;
        self.keep(&file, &json!({ "seeds": seeds, "all": all }));
        Ok(all)
    }

    fn gather(&self, seeds: &[i64]) -> Result<Value, Later> {
        let query = format!("query($ids:[Int]){{Page(perPage:50){{media(id_in:$ids,type:ANIME){{{FIELDS} studios(isMain:true){{nodes{{name}}}} nextAiringEpisode{{airingAt episode}} relations{{edges{{relationType(version:2) node{{id type format}}}}}}}}}}}}");
        let mut all: Vec<Value> = Vec::new();
        let mut known: HashSet<i64> = seeds.iter().copied().collect();
        // Those whose own side stories are its too: the title itself, and what it's the prequel or sequel of.
        let (mut next, mut line): (Vec<i64>, HashSet<i64>) = (seeds.to_vec(), known.clone());
        for _ in 0..STEPS {
            if next.is_empty() { break; }
            let mut got: Vec<Value> = Vec::new();
            for some in next.chunks(50) {
                got.extend(self.queue.ask(&query, json!({ "ids": some }))?["Page"]["media"].as_array().cloned().unwrap_or_default());
            }
            next.clear();
            for m in &got {
                let id = m["id"].as_i64().unwrap_or(0);
                for (kind, to, format) in joined(m) {
                    // A crossover is a side story of several shows: the others aren't followed from it.
                    let follow = match kind { "PREQUEL" | "SEQUEL" => true, "PARENT" => seeds.contains(&id), "SIDE_STORY" => line.contains(&id), _ => false };
                    if !follow || format == "MUSIC" { continue; }
                    if kind != "SIDE_STORY" && line.contains(&id) { line.insert(to); }
                    if known.len() < MOST && known.insert(to) { next.push(to); }
                }
            }
            all.extend(got);
        }
        Ok(json!(all))
    }
}

/// What a title is joined to: how, the other's id and its kind.
fn joined(m: &Value) -> impl Iterator<Item = (&str, i64, &str)> {
    m["relations"]["edges"].as_array().into_iter().flatten().filter(|e| e["node"]["type"] == "ANIME")
        .filter_map(|e| Some((e["relationType"].as_str()?, e["node"]["id"].as_i64()?, e["node"]["format"].as_str().unwrap_or(""))))
}

/// Two weeks for what is over, half a day for what is being shown or still to come, an hour once an episode has aired.
fn stale(all: &Value, age: u64) -> bool {
    let all = || all.as_array().into_iter().flatten();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let aired = all().any(|m| m["nextAiringEpisode"]["airingAt"].as_i64().is_some_and(|t| t < now));
    let open = all().any(|m| matches!(m["status"].as_str(), Some("RELEASING" | "NOT_YET_RELEASED")));
    age > if aired { 60 * 60 } else if open { DAY / 2 } else { 14 * DAY }
}

fn date(d: &Value) -> Value {
    let (Some(y), m, day) = (d["year"].as_i64(), d["month"].as_i64(), d["day"].as_i64()) else { return Value::Null };
    json!(match (m, day) { (Some(m), Some(d)) => format!("{y}-{m:02}-{d:02}"), (Some(m), None) => format!("{y}-{m:02}"), _ => y.to_string() })
}

/// Which of TMDB's episodes a part is: the season, its first and its last there. Only where the days and counts of both
/// agree; without the first, it's in that season and which episodes can't be told.
type Placed = (i64, Option<i64>, Option<i64>);

fn season(m: &Value, row: Option<&Row>, title: &Value, before: &[&Value]) -> Option<Placed> {
    let first = day(&m["startDate"]);
    let count = m["episodes"].as_i64();
    let seasons: Vec<(i64, i64, Option<i64>)> = title["seasons"].as_array()?.iter().filter_map(|s| Some((s["season_number"].as_i64()?, s["episode_count"].as_i64()?, tmdb_day(&s["air_date"])))).filter(|s| s.0 > 0).collect();
    // One with no end yet can be over many of TMDB's seasons (One Piece), unless this is the last of them.
    let last = seasons.iter().map(|s| s.0).max();
    let fits = |s: &(i64, i64, Option<i64>), offset: i64| offset + count.unwrap_or(1) <= s.1 && (count.is_some() || Some(s.0) == last);
    let to = |s: i64, offset: i64| (s, Some(offset + 1), count.map(|c| offset + c));
    if let Some((r, s)) = row.and_then(|r| Some((r, seasons.iter().find(|s| Some(s.0) == r.season)?))) {
        // Further into a season TMDB doesn't say the day: the count has to do.
        if fits(s, r.offset) && (r.offset > 0 || near(s.2, first)) { return Some(to(s.0, r.offset)); }
    }
    let first = first?;
    let s = seasons.iter().filter(|s| s.2.is_some_and(|d| d <= first + 3)).max_by_key(|s| s.2)?;
    let mut offset = 0;
    for b in before.iter().filter(|b| day(&b["startDate"]).is_some_and(|d| d + 3 >= s.2.unwrap_or(0))) { offset += b["episodes"].as_i64()?; }
    // The first of a season has to begin with it.
    if fits(s, offset) && (offset > 0 || near(s.2, Some(first))) { return Some(to(s.0, offset)); }
    // It begins the season, and has more than is in it: TMDB has the rest elsewhere.
    (count.is_some() && offset == 0 && s.2.is_some_and(|d| (d - first).abs() <= 3)).then_some((s.0, None, None))
}

/// When a title came out, for sorting.
fn when(m: &Value) -> (i64, i64, i64, i64) {
    let d = &m["startDate"];
    (d["year"].as_i64().unwrap_or(9999), d["month"].as_i64().unwrap_or(13), d["day"].as_i64().unwrap_or(32), m["id"].as_i64().unwrap_or(0))
}

/// What there is around a title in the order it came out, without what was called off, or adults' extras of a show that isn't.
pub(super) fn in_order<'a>(all: &'a [Value], seeds: &[i64]) -> Vec<&'a Value> {
    let adult = all.iter().filter(|m| m["id"].as_i64().is_some_and(|id| seeds.contains(&id))).all(|m| m["isAdult"] == true);
    let mut all: Vec<&Value> = all.iter().filter(|m| m["status"] != "CANCELLED" && (adult || m["isAdult"] != true)).collect();
    all.sort_by_key(|m| when(m));
    all
}

fn regular(m: &Value, seeds: &[i64], rows: &HashMap<i64, Row>) -> bool {
    let id = m["id"].as_i64().unwrap_or(0);
    seeds.contains(&id) && rows.get(&id).is_none_or(|r| r.season != Some(0)) && matches!(m["format"].as_str(), Some("TV" | "ONA" | "TV_SHORT" | "OVA" | "SPECIAL"))
}

/// The title's first part, whose names and score are taken for the whole of it.
pub(super) fn lead<'a>(all: &[&'a Value], seeds: &[i64], rows: &HashMap<i64, Row>) -> Option<&'a Value> {
    all.iter().find(|m| regular(m, seeds, rows)).or_else(|| all.iter().find(|m| m["id"].as_i64().is_some_and(|id| seeds.contains(&id)))).copied()
}

/// The answer, from all that is around a title:
///
///  - `names` {english, romaji, native}, `studio`, `score` (AniList's, of 100) and `link` (its page there) of the title's
///    first part.
///  - `next` {at (unix seconds), episode, id, season, number}: the next episode to air, of which part, and which of TMDB's.
///  - `parts`: everything of the series, in the order it came out. Each: `id` (AniList's), `title`, `names`, `kind` (Series,
///    Film, OVA, ONA, Special, Shorts), `main` (of the story's line; else an extra), `here` (part of this very title),
///    `tmdb` {show, id} where it's known, `season` {number, from, to} in this title's seasons at TMDB (null where it can't be
///    told, and for parts that aren't `here`; `from` and `to` are null where only the season can be), `episodes`, `minutes`, `start`,
///    `end`, `status` (airing, finished, upcoming), `score`, `studio`, `link`.
///  - `before`, `after`: the ids of the parts whose story comes right before and after this title.
fn answer(all: &[Value], seeds: &[i64], rows: &HashMap<i64, Row>, title: Option<&Value>, now: i64) -> Value {
    let id = |m: &Value| m["id"].as_i64().unwrap_or(0);
    let here = |m: &Value| seeds.contains(&id(m));
    let all = in_order(all, seeds);
    let special = |m: &Value| rows.get(&id(m)).is_some_and(|r| r.season == Some(0));
    let regular = |m: &Value| regular(m, seeds, rows);
    let Some(first) = lead(&all, seeds, rows) else { return json!({}) };
    // The story's line: what the title's first part is joined to by what comes before and after.
    let by_id: HashMap<i64, &Value> = all.iter().map(|m| (id(m), *m)).collect();
    let (mut line, mut look): (HashSet<i64>, Vec<i64>) = (HashSet::new(), all.iter().filter(|m| regular(m)).map(|m| id(m)).chain([id(first)]).collect());
    while let Some(at) = look.pop() {
        if !line.insert(at) { continue; }
        look.extend(by_id.get(&at).into_iter().flat_map(|m| joined(m)).filter(|(kind, to, _)| matches!(*kind, "PREQUEL" | "SEQUEL") && by_id.contains_key(to)).map(|(_, to, _)| to));
    }
    let own: Vec<&Value> = all.iter().copied().filter(|m| regular(m)).collect();
    let empty = Value::Null;
    let places: HashMap<i64, Placed> = own.iter().enumerate().filter(|(_, m)| title.is_some() && m["format"] != "MOVIE")
        .filter_map(|(i, m)| Some((id(m), season(m, rows.get(&id(m)), title.unwrap_or(&empty), &own[..i])?))).collect();
    let names = |m: &Value| json!({ "english": m["title"]["english"], "romaji": m["title"]["romaji"], "native": m["title"]["native"] });
    let parts: Vec<Value> = all.iter().map(|m| {
        let season = match places.get(&id(m)) {
            Some((n, from, to)) => json!({ "number": n, "from": from, "to": to }),
            None if here(m) && special(m) => json!({ "number": 0, "from": null, "to": null }),
            None => Value::Null,
        };
        json!({ "id": id(m), "title": names::titles(m).first(), "names": names(m), "main": line.contains(&id(m)), "here": here(m),
            "kind": match m["format"].as_str().unwrap_or("") { "TV" => "Series", "MOVIE" => "Movie", "OVA" => "OVA", "ONA" => "ONA", "TV_SHORT" => "Shorts", _ => "Special" },
            "tmdb": rows.get(&id(m)).map(|r| json!({ "show": r.show, "id": r.tmdb })), "season": season,
            "episodes": m["episodes"], "minutes": m["duration"], "start": date(&m["startDate"]), "end": date(&m["endDate"]),
            "status": match m["status"].as_str().unwrap_or("") { "RELEASING" | "HIATUS" => "airing", "FINISHED" => "finished", _ => "upcoming" },
            "score": m["averageScore"], "studio": m["studios"]["nodes"][0]["name"], "link": m["siteUrl"] })
    }).collect();
    let next = all.iter().filter(|m| here(m)).filter_map(|m| Some((m["nextAiringEpisode"]["airingAt"].as_i64().filter(|t| *t > now)?, *m))).min_by_key(|(t, _)| *t).map(|(at, m)| {
        let episode = m["nextAiringEpisode"]["episode"].as_i64();
        let place = places.get(&id(m)).zip(episode).and_then(|((s, from, _), e)| Some((*s, (*from)? + e - 1)));
        json!({ "at": at, "episode": episode, "id": id(m), "season": place.map(|p| p.0), "number": place.map(|p| p.1) })
    });
    // From its first part back, and from its last on, past parts of its own: a film between two seasons is neither.
    let beside = |way: &str, from: i64| -> Vec<i64> {
        let (mut out, mut seen, mut look): (Vec<&Value>, HashSet<i64>, Vec<i64>) = (Vec::new(), HashSet::new(), vec![from]);
        while let Some(at) = look.pop() {
            if !seen.insert(at) { continue; }
            for (_, to, _) in by_id.get(&at).into_iter().flat_map(|m| joined(m)).filter(|(kind, ..)| *kind == way) {
                if seeds.contains(&to) { look.push(to); } else if let Some(m) = by_id.get(&to) { out.push(m); }
            }
        }
        out.sort_by_key(|m| when(m));
        out.dedup_by_key(|m| id(m));
        out.into_iter().map(id).collect()
    };
    json!({ "names": names(first), "studio": first["studios"]["nodes"][0]["name"], "score": first["averageScore"], "link": first["siteUrl"], "next": next,
        "parts": parts, "before": beside("PREQUEL", id(first)), "after": beside("SEQUEL", id(own.last().unwrap_or(&first))) })
}
