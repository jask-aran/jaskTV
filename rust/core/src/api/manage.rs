//! /api/manage: the library's folders, its wrong and missing matches, and what a server keeps and runs. The server's own
//! page does the same (`Core::admin_action`); this is for an app, which manages its own core or, with `server=1`, the
//! account's home server. A device paired with a code can't come here (lib.rs).
use crate::messages;
use crate::Core;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// What an app may ask for. The rest of the server's own page (pairing, updates) isn't the library's.
const ACTIONS: &[&[&str]] = &[
    &["folder"], &["folder", "remove"], &["scan"], &["match"], &["unmatch"], &["download", "remove"], &["download", "retry"],
    &["restart", "prowlarr"], &["restart", "torrserver"], &["refresh-lists"], &["pair-code"],
];

/// The answer always says so itself when something couldn't be done: `error`, in words.
pub(super) fn answer(core: &Core, parts: &[&str], query: &HashMap<String, String>, body: Option<&[u8]>) -> Value {
    let body: Option<Value> = body.map(|b| serde_json::from_slice(b).unwrap_or_default());
    if core.link.in_app() && query.contains_key("server") {
        return at_the_server(core, parts, query, body.as_ref());
    }
    match (parts, &body) {
        ([], None) => state(core),
        (["server"], None) => about(core),
        (["folders"], None) => folders(query.get("path").map_or("", String::as_str)),
        (["titles"], None) => {
            let q = query.get("q").map(|q| q.trim()).filter(|q| !q.is_empty());
            let (titles, all) = core.media.as_ref().map(|m| m.titles(q, 40)).unwrap_or_default();
            json!({ "titles": titles, "all": all })
        }
        (["title"], None) => core.media.as_ref().map(|m| m.holding(query.get("key").map_or("", String::as_str))).unwrap_or_default(),
        (["find"], None) => find(core, query),
        // Several files at once: every copy of a film, every part of a show. The answer says what they are now.
        ([what @ ("match" | "unmatch")], Some(form)) if form["ids"].is_array() => {
            let get = |k: &str| form[k].as_str().unwrap_or("").to_string();
            let ids: Vec<&str> = form["ids"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
            for id in &ids {
                let one = HashMap::from([("id".to_string(), id.to_string()), ("kind".into(), get("kind")), ("tmdb".into(), get("tmdb"))]);
                if let Err(e) = core.admin_action(&[*what], &one) { return json!({ "error": e }); }
            }
            if *what == "unmatch" { core.spawn_scan(); }
            json!({ "note": "", "key": ids.first().and_then(|id| core.media.as_ref()?.key_of(id)) })
        }
        // Each is tried from here before it's kept: longer than anyone's request waits.
        (["trackers"], Some(_)) => {
            let services = core.services.clone();
            std::thread::spawn(move || eprintln!("services: starter sites: {}", services.add_starter_trackers().unwrap_or_else(|e| e)));
            messages::note(messages::MANAGE_STARTER_SITES, "Trying the starter sites. The ones that work appear in a minute or two.")
        }
        (["torrents", on @ ("on" | "off")], Some(_)) => match core.services.turn(crate::services::Kind::Prowlarr, *on == "on") {
            Ok(note) => json!({ "note": note }),
            Err(e) => json!({ "error": e }),
        },
        (["devices", "revoke", id], Some(_)) => {
            if core.link.revoke_paired(id) {
                messages::note(messages::MANAGE_DEVICE_REVOKED, "It’s off this PC. Others let in with a code need a new one.")
            } else {
                messages::value(messages::MANAGE_DEVICE_GONE, "That device is gone already.")
            }
        }
        (_, Some(form)) if ACTIONS.contains(&parts) => {
            let form: HashMap<String, String> = form.as_object().into_iter().flatten()
                .map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect();
            let done = core.admin_action(parts, &form);
            if done.is_ok() && parts == ["unmatch"] { core.spawn_scan(); }
            match done { Ok(note) => json!({ "note": note }), Err(e) => json!({ "error": e }) }
        }
        _ => messages::value(messages::MANAGE_UNSUPPORTED, "This version can't do that."),
    }
}

fn state(core: &Core) -> Value {
    let app = core.link.in_app();
    let mut out = core.media.as_ref().map(|m| m.status()).unwrap_or_default();
    out["name"] = json!(crate::jobs::known_as(&core.link.name()));
    out["app"] = json!(app);
    // An app on Android sees only its own folder.
    out["folders_here"] = json!(core.media.is_some() && !(app && cfg!(target_os = "android")));
    out["tmdb"] = json!(!core.tmdb_key().is_empty());
    if app {
        let server = core.link.server_records().into_iter().find(|r| !r.helper && !r.secret.is_empty());
        out["server"] = json!(server.map(|r| crate::jobs::known_as(&r.name).to_string()));
        return out;
    }
    if let Some(l) = &core.library {
        out["downloads"] = l.list();
        out["downloads"]["dir"] = json!(l.dir().display().to_string());
    }
    out["services"] = core.services.status();
    if core.services.manages(crate::services::Kind::Prowlarr) {
        out["sites"] = json!(core.services.prowlarr_indexers().len());
    }
    out
}

/// What this server does for the account's devices: the lists it keeps, how much of them was recognised, who is
/// connected, and the room it all takes.
fn about(core: &Core) -> Value {
    let names = core.provider.names();
    let mut lists: Vec<Value> = core.provider.status().as_object().into_iter().flatten().filter_map(|(k, v)| {
        let (source, action) = k.split_once('/')?;
        let what = match action { "get_live_streams" => "channels", "get_vod_streams" => "films", "get_series" => "shows", "xmltv" => "guide", _ => return None };
        Some(json!({ "playlist": names.get(source)?, "what": what, "items": v["items"], "bytes": v["bytes"], "fetched": v["fetched_at"], "error": v["last_error"] }))
    }).collect();
    lists.sort_by_key(|l| l["playlist"].as_str().unwrap_or("").to_lowercase());
    let m = core.matcher.status();
    let part = |part: &str, checked: &str, matched: &str| json!({ "checked": m[checked], "matched": m[matched], "now": m[part] });
    json!({ "name": crate::jobs::known_as(&core.link.name()), "version": env!("CARGO_PKG_VERSION"), "lists": lists,
        "films": part("films", "films_checked", "films_matched"), "shows": part("shows", "shows_checked", "shows_matched"),
        "devices": near(core), "shared": core.link.serves(), "torrents": torrents(core),
        "code": core.link.pairing_current().map(|(code, until)| json!({ "code": code, "until": until })),
        "paired": core.link.paired_clients().into_iter().map(|(id, name, kind, since)| json!({ "id": id, "name": name, "kind": kind, "since": since })).collect::<Vec<_>>(),
        "space": space(), "free": crate::library::free_bytes(&crate::base_dir()) })
}

/// The account's devices linked to this one now, by name.
pub(crate) fn near(core: &Core) -> Vec<String> {
    core.lan.devices().as_array().into_iter().flatten().filter(|d| d["near"] == true).filter_map(|d| d["name"].as_str().map(str::to_string)).collect()
}

fn torrents(core: &Core) -> Value {
    let on = core.services.manages(crate::services::Kind::Prowlarr);
    json!({ "on": on, "app": core.services.starts_when_needed(), "note": core.services.note(), "sites": if on { core.services.prowlarr_indexers().len() } else { 0 } })
}

/// What each kind of kept thing takes. Tens of thousands of files, so not looked at more than once in a while.
fn space() -> Value {
    static LAST: std::sync::Mutex<Option<(std::time::Instant, Value)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if let Some((at, v)) = last.as_ref() { if at.elapsed() < Duration::from_secs(120) { return v.clone(); } }
    fn size(p: &Path, deep: u8) -> u64 {
        let Ok(inside) = std::fs::read_dir(p) else { return 0 };
        inside.flatten().map(|e| match e.metadata() { Ok(m) if m.is_dir() && deep < 6 => size(&e.path(), deep + 1), Ok(m) if m.is_file() => m.len(), _ => 0 }).sum()
    }
    let base = crate::base_dir();
    let cache = base.join("cache");
    let v = json!([
        { "what": "pictures", "bytes": size(&cache.join("images"), 0) }, { "what": "details", "bytes": size(&cache.join("meta"), 0) },
        { "what": "lists", "bytes": size(&cache.join("provider"), 0) + size(&cache.join("guides"), 0) },
        { "what": "torrents", "bytes": size(&cache.join("torrents"), 0) + size(&base.join("services").join("torrserver"), 0) },
    ]);
    *last = Some((std::time::Instant::now(), v.clone()));
    v
}

/// The same question, asked of the home server.
fn at_the_server(core: &Core, parts: &[&str], query: &HashMap<String, String>, body: Option<&Value>) -> Value {
    let mut path = String::from("/api/manage");
    for p in parts { path += "/"; path += p; }
    let asked: Vec<String> = query.iter().filter(|(k, _)| *k != "server").map(|(k, v)| format!("{k}={}", crate::search::enc(v))).collect();
    if !asked.is_empty() { path += "?"; path += &asked.join("&"); }
    // A match fetches every season of its show. The app itself waits half a minute.
    let within = Duration::from_secs(if body.is_some() { 27 } else { 12 });
    crate::logins::manage(core, &path, body, within)
        .unwrap_or_else(|| {
            let mut answer = messages::value(messages::MANAGE_HOME_UNREACHABLE, "The home server didn't answer. It may be off, or need updating.");
            answer["away"] = json!(true);
            answer
        })
}

/// TMDB's films or shows by name, to identify a file by hand.
fn find(core: &Core, query: &HashMap<String, String>) -> Value {
    let show = query.get("show").is_some_and(|s| s == "1");
    let key = core.tmdb_key();
    if key.is_empty() { return messages::value(messages::MANAGE_TMDB_KEY_MISSING, "Add a TMDB key under Playlists & services first."); }
    let q = format!("query={}", crate::search::enc(query.get("q").map_or("", String::as_str)));
    let found: Option<Value> = core.meta.tmdb(if show { "search/tv" } else { "search/movie" }, &q, &key).and_then(|b| serde_json::from_slice(&b).ok());
    let Some(found) = found else { return messages::value(messages::MANAGE_TMDB_UNREACHABLE, "TMDB didn't answer. Try again in a moment.") };
    let list: Vec<Value> = found["results"].as_array().into_iter().flatten().take(12).map(|v| json!({
        "tmdb": format!("{}/{}", if show { "tv" } else { "movie" }, v["id"]), "title": v["title"].as_str().or(v["name"].as_str()),
        "year": v["release_date"].as_str().or(v["first_air_date"].as_str()).and_then(|d| d.get(..4)),
        "poster": v["poster_path"].as_str().map(|p| format!("https://image.tmdb.org/t/p/w185{p}")) })).collect();
    json!({ "found": list })
}

/// The folders in [`path`], to choose one from; without a path, where to begin.
fn folders(path: &str) -> Value {
    let row = |p: &Path| json!({ "path": p.display().to_string(), "name": p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()) });
    let path = path.trim().trim_matches('"');
    if path.is_empty() {
        return json!({ "path": "", "up": null, "folders": places().iter().map(|p| row(p)).collect::<Vec<_>>() });
    }
    let at = Path::new(path);
    if !at.is_absolute() { return messages::value(messages::MANAGE_FOLDER_RELATIVE, "Type the whole address, from the drive or the first / on."); }
    let read = match std::fs::read_dir(at) {
        Ok(r) => r,
        Err(e) => return json!({ "error": match e.kind() {
            std::io::ErrorKind::NotFound => format!("There's no folder at {path}."),
            std::io::ErrorKind::PermissionDenied => format!("{path} can't be opened from here: no permission."),
            _ => format!("{path} can't be opened."),
        } }),
    };
    let (mut inside, mut videos) = (Vec::new(), 0);
    for e in read.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // Followed where it's a link: a library is often one.
        let Ok(m) = std::fs::metadata(e.path()) else { continue };
        if !m.is_dir() {
            videos += usize::from(crate::media::is_video(&e.path()));
        } else if !hidden(&name, &m) {
            inside.push(e.path());
        }
    }
    inside.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    let more = inside.len() > 400;
    inside.truncate(400);
    // Up from a drive is where one begins.
    let up = at.parent().map_or(String::new(), |p| p.display().to_string());
    json!({ "path": at.display().to_string(), "up": up, "videos": videos, "more": more, "folders": inside.iter().map(|p| row(p)).collect::<Vec<_>>() })
}

fn hidden(name: &str, _m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(_m) & 0x2 != 0 { return true; }
    name.starts_with(['.', '$']) || name == "System Volume Information" || name == "lost+found"
}

/// Where a library is likely to be.
#[cfg(windows)]
fn places() -> Vec<std::path::PathBuf> {
    extern "system" { fn GetLogicalDrives() -> u32; }
    // Not opened one by one: a network drive that is away takes half a minute to say so.
    let drives = unsafe { GetLogicalDrives() };
    let videos = std::env::var_os("USERPROFILE").map(|h| Path::new(&h).join("Videos")).filter(|p| p.is_dir());
    videos.into_iter().chain((0..26u8).filter(|i| drives & (1 << i) != 0).map(|i| format!("{}:\\", (b'A' + i) as char).into())).collect()
}

#[cfg(not(windows))]
fn places() -> Vec<std::path::PathBuf> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    home.into_iter().chain(["/mnt", "/media", "/srv", "/"].map(Into::into)).filter(|p| p.is_dir()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_listed_without_hidden_ones_and_videos_are_counted() {
        let at = std::env::temp_dir().join(format!("jasktv-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        for d in ["Shows", "films", ".cache", "$RECYCLE.BIN"] { std::fs::create_dir_all(at.join(d)).unwrap(); }
        for f in ["one.mkv", "two.MP4", "notes.txt"] { std::fs::write(at.join(f), "x").unwrap(); }
        let v = folders(&at.display().to_string());
        let names: Vec<_> = v["folders"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["films", "Shows"]);
        assert_eq!(v["videos"], 2);
        assert_eq!(v["up"], json!(at.parent().unwrap().display().to_string()));
        assert!(folders(&at.join("gone").display().to_string())["error"].as_str().unwrap().contains("no folder"));
        assert!(folders("films")["error"].is_string(), "an address that isn't whole");
        assert!(!folders("")["folders"].as_array().unwrap().is_empty());
        std::fs::remove_dir_all(&at).unwrap();
    }
}
