//! AniList's scores for the anime cards on a page, many in one question:
//!
//!     POST /api/anime/scores {"titles": ["show:209867", "movie:810693"]} → {"show:209867": 90, "movie:810693": null}
//!     GET  /api/anime/known → the same, for every title asked about before
//!
//! null: not one of AniList's, or nobody has scored it; its card then shows what it otherwise would. A title that isn't in
//! the answer couldn't be asked about now. The score is the one its page has (`page::lead`). Kept a week, and thrown away
//! once no page has shown the title for two months.
use super::{kept, page, Anime, Row, DAY};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

/// The most titles one request may name.
const MOST: usize = 200;

fn now() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64) }

/// "show:123".
fn read(key: &str) -> Option<(bool, i64)> {
    let (kind, id) = key.split_once(':')?;
    let id = id.parse().ok().filter(|n| *n > 0 && *n < crate::api::MADE_UP)?;
    match kind { "show" => Some((true, id)), "movie" => Some((false, id)), _ => None }
}

impl Anime {
    fn kept_scores(&self) -> Map<String, Value> { kept(&self.dir.join("scores.json")).and_then(|(v, _)| v.as_object().cloned()).unwrap_or_default() }

    pub fn known_scores(&self) -> Value { Value::Object(self.kept_scores().into_iter().map(|(k, v)| (k, v[0].clone())).collect()) }

    pub fn scores(&self, asked: &[String]) -> Value {
        let _one = self.scoring.lock().unwrap();
        let mut held = self.kept_scores();
        let now = now();
        let asked: Vec<(&String, (bool, i64))> = asked.iter().take(MOST).filter_map(|k| Some((k, read(k)?))).collect();
        let old: HashMap<(bool, i64), &String> = asked.iter().filter(|(k, _)| held.get(*k).is_none_or(|v| now - v[1].as_i64().unwrap_or(0) > 7 * DAY as i64)).map(|(k, t)| (*t, *k)).collect();
        // Without the list nothing can be told: what was known stays.
        if let Some(rows) = (!old.is_empty()).then(|| self.list.rows(|r| old.contains_key(&(r.show, r.tmdb)))).flatten() {
            let mut of: HashMap<(bool, i64), HashMap<i64, Row>> = HashMap::new();
            for r in rows { of.entry((r.show, r.tmdb)).or_default().insert(r.anilist, r); }
            let mut ids: Vec<i64> = of.values().flat_map(|r| r.keys().copied()).collect::<HashSet<_>>().into_iter().collect();
            ids.sort_unstable();
            let (mut got, mut missed): (Vec<Value>, HashSet<i64>) = (Vec::new(), HashSet::new());
            for some in ids.chunks(50) {
                let query = "query($ids:[Int]){Page(perPage:50){media(id_in:$ids,type:ANIME){id format status isAdult averageScore startDate{year month day}}}}";
                match self.queue.ask(query, json!({ "ids": some })) {
                    Ok(v) if v["Page"]["media"].is_array() => got.extend(v["Page"]["media"].as_array().cloned().unwrap_or_default()),
                    _ => missed.extend(some),
                }
            }
            for (title, key) in &old {
                let score = match of.get(title) {
                    // The list hasn't it: found by its name, once its page was opened.
                    None => self.by_page(title.0, title.1),
                    Some(rows) if rows.keys().any(|id| missed.contains(id)) => continue,
                    Some(rows) => {
                        let seeds: Vec<i64> = rows.keys().copied().collect();
                        let own: Vec<Value> = got.iter().filter(|m| m["id"].as_i64().is_some_and(|id| seeds.contains(&id))).cloned().collect();
                        page::lead(&page::in_order(&own, &seeds), &seeds, rows).map_or(Value::Null, |m| m["averageScore"].clone())
                    }
                };
                held.insert(key.to_string(), json!([score, now]));
            }
            held.retain(|_, v| now - v[1].as_i64().unwrap_or(0) < 60 * DAY as i64);
            self.keep(&self.dir.join("scores.json"), &Value::Object(held.clone()));
        }
        Value::Object(asked.into_iter().filter_map(|(k, _)| Some((k.clone(), held.get(k)?[0].clone()))).collect())
    }

    fn by_page(&self, show: bool, tmdb: i64) -> Value {
        let Some((v, _)) = kept(&self.family_file(show, tmdb)) else { return Value::Null };
        let seeds: Vec<i64> = v["seeds"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
        let all = v["all"].as_array().map(Vec::as_slice).unwrap_or_default();
        page::lead(&page::in_order(all, &seeds), &seeds, &HashMap::new()).map_or(Value::Null, |m| m["averageScore"].clone())
    }
}
