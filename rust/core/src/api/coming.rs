//! The next episodes of what someone watches, for their phone to tell them of (notices.rs), and the thread that keeps the
//! phone's plan as it should be.
//!
//! When: at the minute it airs where AniList has it; else the evening of its air date; at once when the catalogue on disk
//! has it already. The playlist's provider is never asked.
use super::*;
use crate::messages;
use crate::notices::{self, Entry, Plan};

/// Shows looked up for one person, and how long after the last episode someone still counts as watching.
const MOST: usize = 40;
const WATCHING: i64 = 90 * 86_400_000;
const DAY_MS: i64 = 86_400_000;
/// Nothing further off is worth keeping: it's looked at again long before.
const AHEAD: i64 = 21 * DAY_MS;

/// Keeps the plan. Does nothing where nobody listens (a TV, a server).
pub(crate) fn run(core: Arc<Core>) {
    if !notices::wanted() { return; }
    let base = crate::base_dir();
    let mut asked: Option<(String, Vec<(i64, String)>, Instant)> = None;
    // Whatever the file says, once: an app that was force-stopped has lost its alarms.
    notices::tell();
    loop {
        let now = now_ms();
        let profile = core.link.profile();
        let held = crate::reminders::of(&core.link, &profile, now);
        let before = notices::read(&base);
        let mut plan = Plan { profile: profile.clone(), wants: notices::wants(), reminders: held.reminders, teams: held.teams, ..Default::default() };
        if before.profile == profile { plan.episodes = before.episodes; }
        // Said before anything is asked of anyone: another profile's go at once.
        notices::put(&base, plan.clone(), now);
        let mut soon = Duration::from_secs(3600);
        if plan.wants.episodes {
            match core.api.index() {
                Some(ix) => {
                    let shows = core.api.followed(&core, &ix, now);
                    let new = asked.as_ref().is_none_or(|(p, s, at)| *p != profile || *s != shows || at.elapsed() > Duration::from_secs(6 * 3600));
                    if new {
                        plan.episodes = shows.iter().filter_map(|(id, name)| core.api.next_episode(&core, &ix, *id, name, now)).collect();
                        asked = Some((profile, shows, Instant::now()));
                    }
                }
                None => soon = Duration::from_secs(60),
            }
        }
        notices::fetch(&base, &plan, now);
        // Someone else may be on it by now: the next round is theirs.
        if core.link.profile() == plan.profile { notices::put(&base, plan, now_ms()); }
        notices::wait(soon);
        // A list being gone through is one change.
        std::thread::sleep(Duration::from_millis(1500));
    }
}

impl Api {
    /// The shows on the watchlist, and those being watched that weren't taken off Keep watching: TMDB's number and the name.
    fn followed(&self, core: &Core, ix: &Index, now: i64) -> Vec<(i64, String)> {
        let activity = self.activity(core, ix, SourcePolicy::default());
        let profile = core.link.profile();
        let mut out: Vec<(i64, String)> = Vec::new();
        let mut add = |card: &Value| {
            let Some(id) = card["tmdb"].as_i64().filter(|id| card["show"] == true && *id > 0 && *id < MADE_UP) else { return };
            if !out.iter().any(|(o, _)| *o == id) { out.push((id, card["title"].as_str().unwrap_or("").to_string())); }
        };
        for row in activity.iter().filter(|r| now - r["updated_at"].as_i64().unwrap_or(0) < WATCHING) {
            let put_off = core.link.shared("cw", &format!("{profile}|{}", row["identity"].as_str().unwrap_or(""))).and_then(|v| v["t"].as_i64());
            if put_off.is_none_or(|t| row["updated_at"].as_i64().unwrap_or(0) > t) { add(&row["card"]); }
        }
        self.watchlist(core, ix, &activity).iter().for_each(&mut add);
        out.truncate(MOST);
        out
    }

    fn next_episode(&self, core: &Core, ix: &Index, tmdb: i64, name: &str, now: i64) -> Option<Entry> {
        let details = super::tmdb(core, &format!("tv/{tmdb}"), SHOW_QUERY)?;
        // Only what the list has by number: a name isn't sent out for this.
        let anime = if core.anime.listed(true, tmdb) { core.anime.page(true, tmdb, || Some(details.clone())) } else { Value::Null };
        let here = |season: i64, episode: i64| ix.shows(tmdb).iter().any(|c| {
            self.provider_episodes_cached(ix, c.login, &c.series, &Default::default()).iter().any(|e| e["season"] == season && e["episode"] == episode)
        });
        coming(tmdb, name, &details, &anime["next"], here, now)
    }
}

/// `next`: AniList's, {at (unix seconds), episode, season, number}.
fn coming(tmdb: i64, name: &str, details: &Value, next: &Value, here: impl Fn(i64, i64) -> bool, now: i64) -> Option<Entry> {
    let name = if name.is_empty() { details["name"].as_str()? } else { name };
    let entry = |what: String, at: i64, day: Option<String>, text: String, key: &str, args: [(&str, String); 2]| {
        let last = day.as_deref().and_then(noon).unwrap_or(at).max(at);
        (last < now + AHEAD).then(|| Entry {
            id: format!("episode|{tmdb}|{what}"), kind: "episode".into(), at, day, until: last + 2 * DAY_MS, title: name.into(), text,
            key: messages::key(key), args: args.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            open: format!("show/{tmdb}/{}", crate::search::enc(name)),
        })
    };
    if let Some(at) = next["at"].as_i64().map(|s| s * 1000).filter(|at| *at > now - DAY_MS) {
        return match (next["season"].as_i64(), next["number"].as_i64()) {
            (Some(s), Some(n)) => entry(format!("{s}|{n}"), at, None, format!("S{s} E{n} is out"), messages::NOTICE_EPISODE_OUT, [("s", s.to_string()), ("n", n.to_string())]),
            _ => {
                let n = next["episode"].as_i64()?;
                entry(format!("a|{n}"), at, None, format!("Episode {n} is out"), messages::NOTICE_EPISODE_GENERIC_OUT, [("s", String::new()), ("n", n.to_string())])
            }
        };
    }
    // Aired since TMDB's answer was kept, or the day it airs: the last one counts for a day too.
    let of = |e: &Value| Some((e["season_number"].as_i64().filter(|s| *s > 0)?, e["episode_number"].as_i64()?, e["air_date"].as_str().filter(|d| noon(d).is_some())?.to_string()));
    let found = [&details["last_episode_to_air"], &details["next_episode_to_air"]].into_iter().filter_map(of).find(|(_, _, day)| noon(day).unwrap_or(0) > now - DAY_MS);
    let (s, n, day) = found?;
    if here(s, n) {
        return entry(format!("{s}|{n}"), noon(&day)?.min(now), None, format!("S{s} E{n} is ready to watch"), messages::NOTICE_EPISODE_READY,
            [("s", s.to_string()), ("n", n.to_string())]);
    }
    // An evening in America is the next morning in Europe: not said before it can have been shown.
    let american = details["origin_country"].as_array().into_iter().flatten().any(|c| matches!(c.as_str(), Some("US" | "CA" | "MX" | "BR" | "AR" | "CO" | "CL")));
    let at = noon(&day)? + if american { 14 * 3_600_000 } else { 0 };
    entry(format!("{s}|{n}"), at, Some(day), format!("New episode, S{s} E{n}"), messages::NOTICE_NEW_EPISODE, [("s", s.to_string()), ("n", n.to_string())])
}

/// Noon of a day ("2026-12-31") in UTC, in milliseconds.
fn noon(day: &str) -> Option<i64> {
    let mut p = day.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (p.next()??, p.next()??, p.next()??);
    Some(jasktv_engine::live::events::days(y, m, d) * DAY_MS + DAY_MS / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_632_000_000; // 2026-12-30, noon in UTC

    #[test]
    fn a_new_episode_is_told_when_it_is_out_and_once() {
        assert_eq!(noon("2026-12-30"), Some(NOW));
        let show = json!({ "name": "A Show", "origin_country": ["GB"], "next_episode_to_air": { "season_number": 2, "episode_number": 5, "air_date": "2026-12-31" } });
        let e = coming(9, "", &show, &Value::Null, |_, _| false, NOW).unwrap();
        assert_eq!((e.id.as_str(), e.day.as_deref(), e.at, e.text.as_str(), e.open.as_str()), ("episode|9|2|5", Some("2026-12-31"), NOW + DAY_MS, "New episode, S2 E5", "show/9/A%20Show"));
        // In the catalogue already: said now, under the same name, so not a second time that evening.
        let ready = coming(9, "", &show, &Value::Null, |s, n| (s, n) == (2, 5), NOW).unwrap();
        assert_eq!((ready.id, ready.at, ready.day, ready.text.as_str()), (e.id, NOW, None, "S2 E5 is ready to watch"));
        // An American evening.
        let mut american = show.clone();
        american["origin_country"] = json!(["US"]);
        assert_eq!(coming(9, "", &american, &Value::Null, |_, _| false, NOW).unwrap().at, NOW + DAY_MS + 14 * 3_600_000);
        // AniList's minute, where it has one.
        let exact = coming(9, "Its name", &show, &json!({ "at": (NOW + 5000) / 1000, "episode": 17, "season": 2, "number": 5 }), |_, _| false, NOW).unwrap();
        assert_eq!((exact.id.as_str(), exact.at, exact.day, exact.title.as_str(), exact.text.as_str()), ("episode|9|2|5", NOW + 5000, None, "Its name", "S2 E5 is out"));
        assert_eq!(coming(9, "", &show, &json!({ "at": (NOW + 5000) / 1000, "episode": 17 }), |_, _| false, NOW).unwrap().text, "Episode 17 is out");
    }

    #[test]
    fn an_ended_show_or_one_far_off_has_nothing_to_tell() {
        let at = |day: &str| json!({ "name": "A Show", "last_episode_to_air": { "season_number": 1, "episode_number": 9, "air_date": "2024-01-01" }, "next_episode_to_air": { "season_number": 2, "episode_number": 1, "air_date": day } });
        assert_eq!(coming(9, "", &at("2027-06-01"), &Value::Null, |_, _| false, NOW), None);
        assert_eq!(coming(9, "", &json!({ "name": "A Show", "last_episode_to_air": at("")["last_episode_to_air"], "next_episode_to_air": null }), &Value::Null, |_, _| true, NOW), None);
        assert!(coming(9, "", &at("2027-01-02"), &Value::Null, |_, _| false, NOW).is_some());
    }

    #[test]
    fn an_episode_notice_carries_its_key_and_numbers_for_translation() {
        let show = json!({ "name": "A Show", "origin_country": ["GB"], "next_episode_to_air": { "season_number": 2, "episode_number": 5, "air_date": "2026-12-31" } });
        let e = coming(9, "", &show, &Value::Null, |_, _| false, NOW).unwrap();
        let words = (e.key.as_str(), e.args.get("s").map(String::as_str), e.args.get("n").map(String::as_str), e.text.as_str());
        assert_eq!(words, ("core.notice.new_episode", Some("2"), Some("5"), "New episode, S2 E5"));
        let ready = coming(9, "", &show, &Value::Null, |s, n| (s, n) == (2, 5), NOW).unwrap();
        assert_eq!((ready.key.as_str(), ready.args.get("s").map(String::as_str), ready.text.as_str()), ("core.notice.episode_ready", Some("2"), "S2 E5 is ready to watch"));
        let out = coming(9, "", &show, &json!({ "at": (NOW + 5000) / 1000, "season": 2, "number": 5 }), |_, _| false, NOW).unwrap();
        assert_eq!((out.key.as_str(), out.args.get("n").map(String::as_str), out.text.as_str()), ("core.notice.episode_out", Some("5"), "S2 E5 is out"));
        let exact = coming(9, "", &show, &json!({ "at": (NOW + 5000) / 1000, "episode": 17 }), |_, _| false, NOW).unwrap();
        assert_eq!((exact.key.as_str(), exact.args.get("n").map(String::as_str), exact.text.as_str()), ("core.notice.episode_generic_out", Some("17"), "Episode 17 is out"));
    }
}
