//! Who is watching. A profile has its own watch history, watchlist and My TV; playlists, settings and everything else are the
//! account's. They're records like the rest ("pr", by the profile's id: {name, c, lang}), so they can be made before there is an
//! account and go into it at sign-in. Which one a device is on stays with that device.
//!
//! The first one, "main", is always there and has no record until it's named.
use super::*;

/// The Android app calls the first one this by itself, which is no name.
const UNNAMED: &str = "Me";
const MOST: usize = 8;
/// The languages a profile record may carry; Auto is the absence of "lang".
const LANGUAGES: [&str; 5] = ["en", "es", "fr", "de", "pt-BR"];

impl Api {
    pub(super) fn profiles(&self, core: &Core) -> Value { profile_list(&core.link) }

    /// {use: id}, {remove: id}, {id, subtitles} for how they want those to look, {id, language}, or {id, name, colour} to change one; without an id it's a new one, which this device goes to.
    pub(super) fn set_profile(&self, core: &Core, v: &Value) -> Result<Value, String> { change_profile(&core.link, v) }
}

/// The profiles as GET /api/profiles answers them, each with its language; an old or odd record reads Auto.
fn profile_list(link: &crate::link::Link) -> Value {
    let active = link.profile();
    let mut all: Vec<(String, Value)> = link.synced(|s| s.shared.iter().filter(|((c, _), _)| c == "pr").map(|((_, k), v)| (k.clone(), v.clone())).collect());
    if !all.iter().any(|(k, _)| k == "main") { all.push(("main".into(), json!({}))); }
    all.sort_by_key(|(k, v)| (k != "main", v["at"].as_i64().unwrap_or(0), k.clone()));
    json!({ "profiles": all.iter().enumerate().map(|(n, (id, v))| {
        let name = v["name"].as_str().unwrap_or("").trim();
        json!({ "id": id, "name": if id == "main" && name == UNNAMED { "" } else { name }, "colour": v["c"].as_i64().unwrap_or(n as i64), "active": *id == active, "subtitles": v["st"], "language": language_of(v) })
    }).collect::<Vec<_>>() })
}

/// The stored profile language as the app sees it: one of the five codes, or "auto" for absent, old or corrupt values.
fn language_of(v: &Value) -> &'static str {
    let stored = v["lang"].as_str();
    LANGUAGES.iter().copied().find(|code| Some(*code) == stored).unwrap_or("auto")
}

/// Some(None) clears the record's "lang" (Auto); Some(Some(code)) stores it; None refuses.
fn parse_language(text: &str) -> Option<Option<&'static str>> {
    if text == "auto" { return Some(None); }
    LANGUAGES.iter().copied().find(|code| *code == text).map(Some)
}

/// The refusal shape the app reads: a code it names in its own catalogue, with English as the fallback.
fn language_refusal() -> Value {
    json!({ "error": "That isn\u{2019}t a language this version has.", "code": "profile.language" })
}

fn change_profile(link: &Arc<crate::link::Link>, v: &Value) -> Result<Value, String> {
    let known = |id: &str| id == "main" || link.shared("pr", id).is_some();
    if let Some(id) = v["use"].as_str() {
        if !known(id) { return Err("That profile isn\u{2019}t there any more.".into()); }
        link.set_profile(id);
    } else if let Some(id) = v["remove"].as_str() {
        if id == "main" { return Err("The first profile stays.".into()); }
        if link.profile() == id { link.set_profile("main"); }
        link.remove_and_share("pr", id, |_| {})?;
        link.forget_profile(id);
        crate::api::cancel_pending_sign_ins(id);
        if let Err(e) = crate::integrations::forget_link(link, id) {
            return Err(format!("The profile was removed, but its sync records could not be cleaned up: {e}"));
        }
    } else if v.get("language").is_some() {
        // The route wraps Err as {"error": …} only, so the coded refusal goes back as the answer's own shape.
        let Some(want) = v["language"].as_str().and_then(parse_language) else { return Ok(language_refusal()); };
        let id = v["id"].as_str().unwrap_or("main");
        if !known(id) { return Err("That profile isn\u{2019}t there any more.".into()); }
        let mut record = link.shared("pr", id).filter(Value::is_object).unwrap_or_else(|| json!({ "at": now_ms() }));
        match want {
            Some(code) => record["lang"] = json!(code),
            None => { if let Some(obj) = record.as_object_mut() { obj.remove("lang"); } }
        }
        link.put_record("pr", id, record)?;
    } else if v["subtitles"].is_object() {
        // The id is said, not taken from what's active: that may have changed since it was chosen.
        let id = v["id"].as_str().unwrap_or("main");
        if !known(id) { return Err("That profile isn\u{2019}t there any more.".into()); }
        let mut record = link.shared("pr", id).unwrap_or_else(|| json!({ "at": now_ms() }));
        record["st"] = subtitle_look(&v["subtitles"]);
        link.put_record("pr", id, record)?;
    } else {
        let name: String = v["name"].as_str().unwrap_or("").trim().chars().take(24).collect();
        if name.is_empty() { return Err("Give it a name.".into()); }
        let new = v["id"].as_str().is_none();
        let id = v["id"].as_str().map_or_else(|| jasktv_engine::crypto::random_secret(9).chars().filter(char::is_ascii_alphanumeric).collect(), str::to_owned);
        if !new && !known(&id) { return Err("That profile isn\u{2019}t there any more.".into()); }
        let others = link.synced(|s| s.shared.iter().filter(|((c, k), _)| c == "pr" && *k != id).map(|(_, v)| v["name"].as_str().unwrap_or("").to_lowercase()).collect::<Vec<_>>());
        if others.contains(&name.to_lowercase()) { return Err("There is one with that name already.".into()); }
        if new && others.len() + 1 > MOST { return Err(format!("There can be {MOST} profiles.")); }
        let mut record = link.shared("pr", &id).unwrap_or_else(|| json!({ "at": now_ms() }));
        (record["name"], record["c"]) = (json!(name), json!(v["colour"].as_i64().unwrap_or(0).clamp(0, 63)));
        link.put_record("pr", &id, record)?;
        if new { link.set_profile(&id); }
    }
    Ok(profile_list(link))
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
    use std::path::PathBuf;
    use std::sync::Arc;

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

    fn fresh_link(tag: &str) -> (Arc<crate::link::Link>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("jasktv-profiles-{tag}-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = crate::link::Link::load(dir.join("state.json"), "", 0, "full", vec![]);
        (link, dir)
    }

    fn by_id<'a>(v: &'a Value, id: &str) -> &'a Value {
        v["profiles"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap()
    }

    #[test]
    fn a_profile_language_can_be_set_changed_and_cleared() {
        let (link, dir) = fresh_link("language");
        link.put_record("pr", "sam", json!({ "at": 1, "name": "Sam", "c": 2 })).unwrap();
        let list = profile_list(&link);
        assert_eq!(by_id(&list, "main")["language"], "auto");
        assert_eq!(by_id(&list, "sam")["language"], "auto");

        let list = change_profile(&link, &json!({ "id": "sam", "language": "es" })).unwrap();
        assert_eq!(by_id(&list, "sam")["language"], "es");
        assert_eq!(by_id(&list, "sam")["name"], "Sam");
        assert_eq!(by_id(&list, "sam")["colour"], 2, "a language edit keeps the rest of the record");
        assert_eq!(link.shared("pr", "sam").unwrap()["lang"], "es");

        let list = change_profile(&link, &json!({ "id": "sam", "language": "en" })).unwrap();
        assert_eq!(by_id(&list, "sam")["language"], "en");
        assert_eq!(link.shared("pr", "sam").unwrap()["name"], "Sam");

        let list = change_profile(&link, &json!({ "id": "sam", "language": "auto" })).unwrap();
        assert_eq!(by_id(&list, "sam")["language"], "auto");
        assert!(link.shared("pr", "sam").unwrap().get("lang").is_none(), "Auto stores no lang");
        assert_eq!(link.shared("pr", "sam").unwrap()["name"], "Sam");
        drop(link);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_records_without_a_language_read_auto() {
        let (link, dir) = fresh_link("old-lang");
        link.put_record("pr", "old", json!({ "at": 1, "name": "Old", "c": 3 })).unwrap();
        link.put_record("pr", "odd", json!({ "at": 2, "name": "Odd", "lang": "klingon" })).unwrap();
        let list = profile_list(&link);
        assert_eq!(by_id(&list, "old")["language"], "auto");
        assert_eq!(by_id(&list, "odd")["language"], "auto");
        drop(link);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_invalid_language_is_refused_with_a_code_and_leaves_the_record_alone() {
        let (link, dir) = fresh_link("bad-lang");
        change_profile(&link, &json!({ "id": "main", "language": "fr" })).unwrap();
        let before = link.shared("pr", "main").unwrap();
        let refused = change_profile(&link, &json!({ "id": "main", "language": "xx" })).unwrap();
        assert_eq!(refused["error"], "That isn\u{2019}t a language this version has.");
        assert_eq!(refused["code"], "profile.language");
        assert_eq!(link.shared("pr", "main").unwrap(), before);
        let not_text = change_profile(&link, &json!({ "id": "main", "language": 7 })).unwrap();
        assert_eq!(not_text["code"], "profile.language");
        assert_eq!(profile_list(&link)["profiles"].as_array().unwrap().iter().find(|p| p["id"] == "main").unwrap()["language"], "fr");
        assert_eq!(change_profile(&link, &json!({ "id": "gone", "language": "es" })), Err("That profile isn\u{2019}t there any more.".to_string()));
        drop(link);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn switching_profiles_carries_each_one_language() {
        let (link, dir) = fresh_link("switch-lang");
        change_profile(&link, &json!({ "id": "main", "language": "fr" })).unwrap();
        let created = change_profile(&link, &json!({ "name": "Sam", "colour": 4 })).unwrap();
        let sam_id = created["profiles"].as_array().unwrap().iter().find(|p| p["active"] == true).unwrap()["id"].as_str().unwrap().to_owned();
        let sam = by_id(&created, &sam_id);
        assert_eq!((sam["active"].as_bool(), sam["language"].as_str()), (Some(true), Some("auto")));
        change_profile(&link, &json!({ "id": sam_id, "language": "es" })).unwrap();
        let to_main = change_profile(&link, &json!({ "use": "main" })).unwrap();
        assert_eq!((by_id(&to_main, "main")["active"].as_bool(), by_id(&to_main, "main")["language"].as_str()), (Some(true), Some("fr")));
        assert_eq!((by_id(&to_main, &sam_id)["active"].as_bool(), by_id(&to_main, &sam_id)["language"].as_str()), (Some(false), Some("es")));
        let back = change_profile(&link, &json!({ "use": sam_id })).unwrap();
        assert_eq!((by_id(&back, &sam_id)["active"].as_bool(), by_id(&back, &sam_id)["language"].as_str()), (Some(true), Some("es")));
        drop(link);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_language_survives_a_round_trip_through_the_shared_profile_record() {
        let (tv, dir) = fresh_link("sync-tv");
        change_profile(&tv, &json!({ "id": "main", "language": "de" })).unwrap();
        // What core shares to the account is the whole "pr" record; another device puts that same record in and reads it.
        let shared = tv.shared("pr", "main").unwrap();
        assert_eq!(shared["lang"], "de");
        let phone_dir = std::env::temp_dir().join(format!("jasktv-profiles-sync-phone-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&phone_dir).unwrap();
        let phone = crate::link::Link::load(phone_dir.join("state.json"), "", 0, "full", vec![]);
        phone.put_record("pr", "main", shared).unwrap();
        let list = profile_list(&phone);
        assert_eq!(by_id(&list, "main")["language"], "de");
        drop(phone);
        drop(tv);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(phone_dir);
    }

    #[test]
    fn removing_a_profile_also_removes_its_trakt_and_simkl_credentials_and_sync_records() {
        let (link, dir) = fresh_link("forget-integrations");
        link.put_record("pr", "sam", json!({ "at": 1, "name": "Sam", "c": 2 })).unwrap();
        for service in [crate::integrations::Service::Trakt, crate::integrations::Service::Simkl] {
            let name = service.name();
            link.put_record("st", &service.connection_key("sam"), json!({ "token": "t", "refresh": "r", "expiresAt": 0, "user": "sam" })).unwrap();
            link.put_record("st", &service.state_key("sam"), json!({ "sent": {}, "pending": [] })).unwrap();
            link.put_record("st", &format!("{name}Pending:sam:movie:1|1"), json!({ "id": "movie:1", "tmdb": 1, "at_ms": 1 })).unwrap();
            link.put_record("st", &format!("{name}Sent:sam:movie:1|1"), json!(true)).unwrap();
        }
        change_profile(&link, &json!({ "remove": "sam" })).unwrap();
        assert!(link.shared("pr", "sam").is_none());
        let left: Vec<String> = link.synced(|s| s.settings.keys().filter(|k| k.ends_with(":sam") || k.contains(":sam:")).cloned().collect());
        assert!(left.is_empty(), "integrated credentials and sync records stayed: {left:?}");
        drop(link);
        let _ = std::fs::remove_dir_all(dir);
    }
}
