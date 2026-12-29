//! What a file is, where TMDB's search had nothing for its name or something that plainly isn't it. AniList has to agree
//! with all the file says (names.rs), and the episode's place in TMDB's seasons has to agree with the days both give:
//! a file that is left alone does less harm than one under the wrong title.
use super::{day, names, near, tmdb_day, Anime, Later, Row, Tmdb};
use serde_json::Value;

/// Files whose names say the same: a film, or episodes of one show.
pub struct Asked {
    pub film: bool,
    /// The likeliest first.
    pub names: Vec<String>,
    pub year: Option<i32>,
    /// The season and episode each file's name says.
    pub files: Vec<(Option<i32>, Option<i32>)>,
}

/// What a file turned out to be.
#[derive(Debug, Clone, PartialEq)]
pub enum At {
    /// TMDB's title, the season and episode there where that isn't what the name says, and AniList's id.
    Tmdb(Value, Option<(i32, i32)>, i64),
    /// AniList's title, which TMDB hasn't.
    Own(Value),
    No,
}

/// Why nothing could be said this time.
#[derive(Debug, PartialEq)]
pub enum Why {
    Anilist(Later),
    /// TMDB, or the list that says which title is which, can't be had.
    Away,
}

impl From<Later> for Why {
    fn from(l: Later) -> Self { Why::Anilist(l) }
}

/// A show in TMDB: its regular episodes in order, season by season, as far as they're asked for.
struct Show<'a> {
    id: i64,
    tmdb: Tmdb<'a>,
    /// Number, how many episodes, first day.
    seasons: Vec<(i64, i64, Option<i64>)>,
}

/// An episode of a season: its number and its day.
type Episode = (i64, Option<i64>);

impl Show<'_> {
    fn episodes(&self, season: i64) -> Result<Vec<Episode>, Why> {
        let v = (self.tmdb)(&format!("tv/{}/season/{season}", self.id), "").ok_or(Why::Away)?;
        let mut all: Vec<Episode> = v["episodes"].as_array().into_iter().flatten().filter_map(|e| Some((e["episode_number"].as_i64()?, tmdb_day(&e["air_date"])))).collect();
        all.sort();
        Ok(all)
    }

    /// The regular episode with `n` before it, counted through all seasons.
    fn nth(&self, mut n: i64) -> Result<Option<(i64, Episode)>, Why> {
        for (season, count, _) in self.seasons.iter().filter(|s| s.0 > 0) {
            if n < *count { return Ok(self.episodes(*season)?.get(n as usize).map(|e| (*season, *e))); }
            n -= count;
        }
        Ok(None)
    }

    fn before(&self, season: i64) -> i64 {
        self.seasons.iter().filter(|s| s.0 > 0 && s.0 < season).map(|s| s.1).sum()
    }

    /// Where a title of AniList's begins: season 0 and the place in it, or 1 and the place among all regular episodes.
    fn begins(&self, row: Option<&Row>, m: &Value) -> Result<Option<(bool, i64)>, Why> {
        let first = day(&m["startDate"]);
        if let Some((season, offset)) = row.and_then(|r| Some((r.season.filter(|s| *s > 0)?, r.offset))) {
            if self.seasons.iter().any(|s| s.0 == season && offset < s.1) {
                let e = self.episodes(season)?;
                if e.get(offset as usize).is_some_and(|e| near(e.1, first)) { return Ok(Some((true, self.before(season) + offset))); }
            }
        }
        // The list is behind TMDB, or doesn't say: the season being shown when it began, and the episode of that day.
        let Some(first) = first else { return Ok(None) };
        let special = row.is_some_and(|r| r.season == Some(0));
        let season = if special { Some(0) } else { self.seasons.iter().filter(|s| s.0 > 0 && s.2.is_some_and(|d| d <= first + 3)).max_by_key(|s| s.2).map(|s| s.0) };
        let Some(season) = season else { return Ok(None) };
        let at = self.episodes(season)?.iter().position(|e| e.1.is_some_and(|d| (d - first).abs() <= 3)).map(|i| i as i64);
        Ok(at.map(|i| (!special, if special { i } else { self.before(season) + i })))
    }
}

impl Anime {
    /// What each of these files is. `had`: what TMDB's search gave, which plainly isn't what the name says.
    pub fn identify(&self, asked: &Asked, had: Option<i64>, tmdb: Tmdb) -> Result<Vec<At>, Why> {
        let none = || Ok(vec![At::No; asked.files.len()]);
        let names: Vec<String> = asked.names.iter().filter(|n| n.chars().count() > 1 && n.chars().count() < 120).cloned().collect();
        if names.is_empty() { return none(); }
        let mut found = self.found(&names)?;
        // Each name against what was found for it.
        let hit = names.iter().find_map(|n| {
            let all = found.remove(n)?;
            names::agreed(&names::Sought { names: std::slice::from_ref(n), film: asked.film, year: asked.year.map(i64::from) }, &all).map(|(m, n, proper)| (m.clone(), n, proper))
        });
        let Some((m, name, proper)) = hit else { return none() };
        let anilist = m["id"].as_i64().unwrap_or(0);
        let rows = self.list.rows(|r| r.anilist == anilist).ok_or(Why::Away)?;
        let row = match rows.iter().filter(|r| r.show != asked.film).collect::<Vec<_>>()[..] { [one] => Some(*one), _ => None };
        let unlisted = if rows.is_empty() { self.unlisted(&m, &name, asked.film, tmdb)? } else { None };
        let Some(id) = row.map(|r| r.tmdb).or(unlisted) else {
            // A name its fans gave it isn't enough to take a file from what TMDB found.
            return Ok(asked.files.iter().map(|f| if (had.is_none() || proper) && own(&m, *f) { At::Own(m.clone()) } else { At::No }).collect());
        };
        if had.is_some_and(|h| h != id) && !proper { return none(); }
        let title = tmdb(&format!("{}/{id}", if asked.film { "movie" } else { "tv" }), "").ok_or(Why::Away)?;
        if asked.film {
            let same = tmdb_day(&title["release_date"]).zip(day(&m["startDate"])).is_none_or(|(a, b)| (a - b).abs() <= 400);
            return Ok(vec![if same { At::Tmdb(title, None, anilist) } else { At::Own(m) }; asked.files.len()]);
        }
        let seasons = title["seasons"].as_array().into_iter().flatten().filter_map(|s| Some((s["season_number"].as_i64()?, s["episode_count"].as_i64().unwrap_or(0), tmdb_day(&s["air_date"])))).collect();
        let show = Show { id, tmdb, seasons };
        let begins = show.begins(row.as_ref(), &m)?;
        asked.files.iter().map(|f| {
            Ok(match place(&show, begins, row.as_ref(), &m, &name, *f)? {
                Place::Known(at) => At::Tmdb(title.clone(), at, anilist),
                // It's this anime, and TMDB doesn't have it where the list says.
                Place::Unknown if own(&m, *f) && had != Some(id) && (had.is_none() || proper) => At::Own(m.clone()),
                _ => At::No,
            })
        }).collect()
    }

    /// The TMDB title of an anime the list hasn't: one whose name there is just the same, from the same place and time.
    fn unlisted(&self, m: &Value, name: &names::Name, film: bool, tmdb: Tmdb) -> Result<Option<i64>, Why> {
        if name.season > 1 || name.part > 1 { return Ok(None); }
        let (kind, own, dated) = if film { ("movie", "original_title", "release_date") } else { ("tv", "original_name", "first_air_date") };
        for title in [m["title"]["native"].as_str(), m["title"]["english"].as_str()].into_iter().flatten() {
            let v = tmdb(&format!("search/{kind}"), &format!("query={}", crate::search::enc(title))).ok_or(Why::Away)?;
            let is = |r: &&Value| [&r[own], &r["name"], &r["title"]].iter().filter_map(|t| t.as_str()).any(|t| names::titles(m).iter().any(|n| names::name(n) == names::name(t)))
                && matches!(r["original_language"].as_str(), Some("ja" | "zh" | "cn" | "ko")) && tmdb_day(&r[dated]).zip(day(&m["startDate"])).is_some_and(|(a, b)| (a - b).abs() <= super::NEAR);
            if let [one] = v["results"].as_array().into_iter().flatten().filter(is).collect::<Vec<_>>()[..] { return Ok(one["id"].as_i64()); }
        }
        Ok(None)
    }
}

/// Whether the file can be one of this title's: an episode it has.
fn own(m: &Value, (season, episode): (Option<i32>, Option<i32>)) -> bool {
    season.unwrap_or(1) < 2 && episode.is_none_or(|n| m["episodes"].as_i64().is_none_or(|all| i64::from(n) <= all))
}

enum Place {
    /// Of the show, and where: None is where the name says.
    Known(Option<(i32, i32)>),
    Unknown,
    /// Not an episode of what the name says.
    Not,
}

fn place(show: &Show, begins: Option<(bool, i64)>, row: Option<&Row>, m: &Value, name: &names::Name, (season, n): (Option<i32>, Option<i32>)) -> Result<Place, Why> {
    let (Some(season), Some(n)) = (season.map(i64::from), n.map(i64::from)) else { return Ok(Place::Known(None)) };
    // The show's extras are numbered in ways of their own.
    if season == 0 { return Ok(Place::Known(None)); }
    let later = name.season > 1 || name.part > 1 || begins.is_some_and(|(regular, at)| !regular || at > 0);
    // "Final Season Part 2 S04E20": TMDB's own season, said outright.
    if season > 1 && row.is_some_and(|r| r.season == Some(season)) && show.seasons.iter().any(|s| s.0 == season) && show.episodes(season)?.iter().any(|e| e.0 == n) {
        return Ok(Place::Known(None));
    }
    let within = season == 1 || season == name.season || row.is_some_and(|r| r.season == Some(season) && later);
    if !within {
        // "Shingeki no Kyojin S02E05": the show's own name, and a season of TMDB's.
        if later { return Ok(Place::Not); }
        return Ok(if show.episodes(season)?.iter().any(|e| e.0 == n) { Place::Known(None) } else { Place::Not });
    }
    let Some((regular, at)) = begins else { return Ok(Place::Unknown) };
    let to = |s: i64, e: i64| Place::Known((s != season || e != n).then_some((s as i32, e as i32)));
    let count = m["episodes"].as_i64();
    if !regular {
        if count.is_some_and(|c| n > c) { return Ok(Place::Not); }
        return Ok(show.episodes(0)?.get((at + n - 1) as usize).map_or(Place::Unknown, |e| to(0, e.0)));
    }
    let (first, last) = (day(&m["startDate"]), day(&m["endDate"]));
    if count.is_none_or(|c| n <= c) {
        return Ok(match show.nth(at + n - 1)? {
            Some((s, (e, aired))) if last.zip(aired).is_none_or(|(l, d)| d <= l + super::NEAR) => to(s, e),
            _ => Place::Unknown,
        });
    }
    // More than it has: counted from the show's first episode. A later season's has to be one of its own.
    Ok(match show.nth(n - 1)? {
        Some((s, (e, aired))) if !later || (n > at && aired.zip(first).is_some_and(|(d, f)| d >= f - 7) && aired.zip(last).is_none_or(|(d, l)| d <= l + 7)) => to(s, e),
        _ => Place::Not,
    })
}
