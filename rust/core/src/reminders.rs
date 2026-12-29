//! What someone asked to be told about in live TV: single games and programmes, and every game of a team. It is the profile's,
//! so what is set on a TV rings on that person's phone and on nobody else's.
//!
//! Records of the account ("rm"): `<profile>|r|<what>` holds {title, at, keys}, `<profile>|t|<team>` that a team is followed so.
//! Kept here first and sent after (`Link::keep`): a bell works without the internet.
use crate::link::Link;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

const HOUR: i64 = 3_600_000;

/// `id`: a game's own, or a programme's "<channel>|<start>".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reminder {
    pub id: String,
    pub title: String,
    pub at: i64,
    pub keys: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reminders {
    pub reminders: Vec<Reminder>,
    pub teams: Vec<String>,
}

/// What `profile` asked for that is still to come, or began a few hours ago.
pub fn of(link: &Link, profile: &str, now: i64) -> Reminders {
    let mut out = Reminders::default();
    link.synced(|s| {
        for ((_, key), v) in s.shared.iter().filter(|((c, _), _)| c == "rm") {
            let Some(rest) = key.strip_prefix(profile).and_then(|r| r.strip_prefix('|')) else { continue };
            match rest.split_once('|') {
                Some(("r", id)) => {
                    let Ok(r) = serde_json::from_value::<Reminder>(v.clone()) else { continue };
                    if r.at > now - 6 * HOUR { out.reminders.push(Reminder { id: id.into(), ..r }); }
                }
                Some(("t", team)) => out.teams.push(team.into()),
                _ => {}
            }
        }
    });
    out.reminders.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    out.teams.sort();
    out
}

/// {set: reminder}, {unset: id}, {team: id, on} or {adopt: {reminders, teams}}: what an app from before kept on its own device,
/// which goes to the profile the device is on. Anything else changes nothing. The answer is the list as it is then.
pub fn answer(link: &Arc<Link>, v: &Value, now: i64) -> Value {
    let me = link.profile();
    let held = |key: &str| link.shared("rm", key).is_some();
    let set = |r: &Value, over: bool| {
        let Ok(r) = serde_json::from_value::<Reminder>(r.clone()) else { return };
        let key = format!("{me}|r|{}", r.id);
        if r.id.is_empty() || r.at < now - HOUR || (!over && held(&key)) { return; }
        link.keep("rm", &key, Some(json!({ "title": r.title, "at": r.at, "keys": r.keys })));
    };
    let team = |id: &str, on: bool| {
        let key = format!("{me}|t|{id}");
        if !id.is_empty() && on != held(&key) { link.keep("rm", &key, on.then(|| json!({ "at": now }))); }
    };
    if v["set"].is_object() {
        set(&v["set"], true);
        // Those long past go when another is set.
        let old: Vec<String> = link.synced(|s| s.shared.iter()
            .filter(|((c, k), r)| c == "rm" && k.strip_prefix(&me).is_some_and(|k| k.starts_with("|r|")) && r["at"].as_i64().unwrap_or(0) < now - 24 * HOUR)
            .map(|((_, k), _)| k.clone()).collect());
        for key in old { link.keep("rm", &key, None); }
    } else if let Some(id) = v["unset"].as_str() {
        let key = format!("{me}|r|{id}");
        if held(&key) { link.keep("rm", &key, None); }
    } else if let Some(id) = v["team"].as_str() {
        team(id, v["on"] == true);
    } else if v["adopt"].is_object() {
        for r in v["adopt"]["reminders"].as_array().into_iter().flatten() { set(r, false); }
        for t in v["adopt"]["teams"].as_array().into_iter().flatten().filter_map(Value::as_str) { team(t, true); }
    }
    let mut out = json!(of(link, &me, now));
    out["profile"] = json!(me);
    out
}
