//! Who is watching. A profile has its own watch history, watchlist and My TV; playlists, settings and everything else are the
//! account's. They're records like the rest ("pr", by the profile's id: {name, c}), so they can be made before there is an
//! account and go into it at sign-in. Which one a device is on stays with that device.
//!
//! The first one, "main", is always there and has no record until it's named.
use super::*;

/// The Android app calls the first one this by itself, which is no name.
const UNNAMED: &str = "Me";
const MOST: usize = 8;

impl Api {
    pub(super) fn profiles(&self, core: &Core) -> Value {
        let active = core.link.profile();
        let mut all: Vec<(String, Value)> = core.link.synced(|s| s.shared.iter().filter(|((c, _), _)| c == "pr").map(|((_, k), v)| (k.clone(), v.clone())).collect());
        if !all.iter().any(|(k, _)| k == "main") { all.push(("main".into(), json!({}))); }
        all.sort_by_key(|(k, v)| (k != "main", v["at"].as_i64().unwrap_or(0), k.clone()));
        json!({ "profiles": all.iter().enumerate().map(|(n, (id, v))| {
            let name = v["name"].as_str().unwrap_or("").trim();
            json!({ "id": id, "name": if id == "main" && name == UNNAMED { "" } else { name }, "colour": v["c"].as_i64().unwrap_or(n as i64), "active": *id == active, "subtitles": v["st"] })
        }).collect::<Vec<_>>() })
    }

    /// {use: id}, {remove: id}, {id, subtitles} for how they want those to look, or {id, name, colour} to change one; without an id it's a new one, which this device goes to.
    pub(super) fn set_profile(&self, core: &Core, v: &Value) -> Result<Value, String> {
        let known = |id: &str| id == "main" || core.link.shared("pr", id).is_some();
        if let Some(id) = v["use"].as_str() {
            if !known(id) { return Err("That profile isn\u{2019}t there any more.".into()); }
            core.link.set_profile(id);
        } else if let Some(id) = v["remove"].as_str() {
            if id == "main" { return Err("The first profile stays.".into()); }
            if core.link.profile() == id { core.link.set_profile("main"); }
            core.link.remove_and_share("pr", id, |_| {})?;
            core.link.forget_profile(id);
        } else if v["subtitles"].is_object() {
            // The id is said, not taken from what's active: that may have changed since it was chosen.
            let id = v["id"].as_str().unwrap_or("main");
            if !known(id) { return Err("That profile isn\u{2019}t there any more.".into()); }
            let mut record = core.link.shared("pr", id).unwrap_or_else(|| json!({ "at": now_ms() }));
            record["st"] = subtitle_look(&v["subtitles"]);
            core.link.put_record("pr", id, record)?;
        } else {
            let name: String = v["name"].as_str().unwrap_or("").trim().chars().take(24).collect();
            if name.is_empty() { return Err("Give it a name.".into()); }
            let new = v["id"].as_str().is_none();
            let id = v["id"].as_str().map_or_else(|| jasktv_engine::crypto::random_secret(9).chars().filter(char::is_ascii_alphanumeric).collect(), str::to_owned);
            if !new && !known(&id) { return Err("That profile isn\u{2019}t there any more.".into()); }
            let others = core.link.synced(|s| s.shared.iter().filter(|((c, k), _)| c == "pr" && *k != id).map(|(_, v)| v["name"].as_str().unwrap_or("").to_lowercase()).collect::<Vec<_>>());
            if others.contains(&name.to_lowercase()) { return Err("There is one with that name already.".into()); }
            if new && others.len() + 1 > MOST { return Err(format!("There can be {MOST} profiles.")); }
            let mut record = core.link.shared("pr", &id).unwrap_or_else(|| json!({ "at": now_ms() }));
            (record["name"], record["c"]) = (json!(name), json!(v["colour"].as_i64().unwrap_or(0).clamp(0, 63)));
            core.link.put_record("pr", &id, record)?;
            if new { core.link.set_profile(&id); }
        }
        Ok(self.profiles(core))
    }
}

/// A look of subtitles (the app's `subs::Style`) with nothing else in it: the record goes to every device.
fn subtitle_look(v: &Value) -> Value {
    let n = |k: &str| v[k].as_u64().unwrap_or(0).min(9);
    json!({ "ink": n("ink"), "back": n("back"), "strength": n("strength"), "weight": n("weight"), "own": v["own"] != false })
}

/// A watchlist record's key without its profile, when it is `profile`'s. The first profile's have none, as before there were
/// any others.
pub(super) fn listed<'a>(key: &'a str, profile: &str) -> Option<&'a str> {
    match key.strip_prefix("p:") {
        None => (profile == "main").then_some(key),
        Some(rest) => rest.strip_prefix(profile)?.strip_prefix('|'),
    }
}

/// The part of a saved page's name that says whose it is.
pub(crate) fn view_of(key: String, profile: &str) -> String {
    if profile == "main" { key } else { format!("{key}{}p={profile}", if key.contains('?') { '&' } else { '?' }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_of_subtitles_has_only_what_belongs_in_it() {
        let look = json!({ "ink": 1, "back": 3, "strength": 2, "weight": 0, "own": false });
        assert_eq!(subtitle_look(&look), look);
        assert_eq!(subtitle_look(&json!({ "ink": -4, "back": "x", "strength": 400, "more": "y" })), json!({ "ink": 0, "back": 0, "strength": 9, "weight": 0, "own": true }));
    }

    #[test]
    fn each_has_its_own_watchlist() {
        assert_eq!((listed("movie|tmdb|5", "main"), listed("movie|tmdb|5", "ab")), (Some("movie|tmdb|5"), None));
        assert_eq!((listed("p:ab|movie|tmdb|5", "ab"), listed("p:ab|movie|tmdb|5", "main"), listed("p:abc|movie|tmdb|5", "ab")), (Some("movie|tmdb|5"), None, None));
        assert_eq!((view_of("library".into(), "main"), view_of("library?a=1".into(), "ab"), view_of("live".into(), "ab")), ("library".into(), "library?a=1&p=ab".into(), "live?p=ab".into()));
    }
}
