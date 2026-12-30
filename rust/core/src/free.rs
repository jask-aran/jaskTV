//! What jaskTV has to watch before anything is added: broadcasters' own live streams, and films, each with its owner's
//! permission written beside it in free/channels.json and free/films.json. Nothing goes in without those words.
//!
//! The channels are a playlist of core's own ([`UID`]) and the films an add-on of core's own ([`ADDON`]), so everything
//! that is done with a playlist's channels and an add-on's films is done with these. Neither is ever written to an account.
//!
//!  - GET  /api/free: `{on, chosen, films: [card], channels: [{key, name, about, logo, country, language}]}`.
//!  - POST /api/free {"on"}: with other playlists too, or not at all. Until someone says, they are there while there's no
//!    other playlist.
use crate::link::Synced;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// The playlist's id, and its made-up address.
pub const UID: &str = "free";
const ADDRESS: &str = "free:channels";
/// The add-on's id. A real one's is ten hexadecimal digits.
pub const ADDON: &str = "free";
pub const SETTING: &str = "freeToWatch";
const NAME: &str = "Free channels";

#[derive(Deserialize, Debug)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Two letters, "" for one that is for everywhere.
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub logo: String,
    /// What it's filed under in the guide.
    pub group: String,
    pub about: String,
    pub owner: String,
    /// The owner's words that allow it, where they are and when they were read.
    pub words: String,
    pub evidence: String,
    pub checked: String,
}

#[derive(Deserialize, Debug)]
pub struct Film {
    pub id: String,
    pub title: String,
    pub year: i64,
    pub tmdb: i64,
    pub about: String,
    pub url: String,
    pub height: i32,
    pub seconds: i64,
    #[serde(default)]
    pub poster: String,
    #[serde(default)]
    pub backdrop: String,
    pub licence: String,
    pub words: String,
    pub evidence: String,
    pub checked: String,
}

pub fn channels() -> &'static [Channel] {
    static ALL: OnceLock<Vec<Channel>> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(include_str!("free/channels.json")).unwrap_or_default())
}

pub fn films() -> &'static [Film] {
    static ALL: OnceLock<Vec<Film>> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(include_str!("free/films.json")).unwrap_or_default())
}

pub fn film(tmdb: i64) -> Option<&'static Film> { films().iter().find(|f| f.tmdb == tmdb) }

/// Whether they are shown: as chosen, else while no other playlist is on.
pub fn on(s: &Synced) -> bool {
    s.settings.get(SETTING).and_then(Value::as_bool).unwrap_or_else(|| s.playlists.values().all(|p| p["enabled"] == false))
}

fn playlist() -> Value { json!({ "uid": UID, "name": NAME, "kind": "M3U", "url": ADDRESS, "enabled": true }) }

impl Synced {
    /// The playlists there is something to watch from: the person's own, and the free channels while they're shown.
    pub fn every_playlist(&self) -> BTreeMap<String, Value> {
        let mut all = self.playlists.clone();
        if !channels().is_empty() && on(self) { all.insert(UID.into(), playlist()); }
        all
    }

    /// One of those.
    pub fn a_playlist(&self, uid: &str) -> Option<Value> {
        if uid == UID { return (!channels().is_empty() && on(self)).then(playlist); }
        self.playlists.get(uid).cloned()
    }
}

/// Whether that is the free channels' address.
pub fn ours(url: &str) -> bool { url == ADDRESS }

/// The channels as a playlist's streams and categories (`Provider::fetch_m3u`).
pub fn lists() -> (Vec<Value>, Vec<Value>) {
    let streams = channels().iter().map(|c| json!({ "stream_id": c.id, "name": c.name, "category_id": c.group, "stream_icon": c.logo, "epg_channel_id": "", "url": c.url })).collect();
    let groups: std::collections::BTreeSet<&str> = channels().iter().map(|c| c.group.as_str()).collect();
    (streams, groups.into_iter().map(|g| json!({ "category_id": g, "category_name": g })).collect())
}

fn picture(path: &str, size: &str) -> Value {
    if path.starts_with('/') { json!(format!("https://image.tmdb.org/t/p/{size}{path}")) } else if path.is_empty() { Value::Null } else { json!(path) }
}

fn card(f: &Film) -> Value {
    json!({ "key": format!("movie:{}", f.tmdb), "title": f.title, "year": f.year, "tmdb": f.tmdb, "show": false, "overview": f.about,
        "poster": picture(&f.poster, "w342"), "backdrop": picture(&f.backdrop, "w1280"), "quality": f.height, "genres": [], "originalLanguage": null, "nsfw": false, "owned": false })
}

/// What a title page has of a film when nobody else can be asked about it.
pub fn details(tmdb: i64) -> Option<Value> {
    let f = film(tmdb)?;
    Some(json!({ "tmdb": tmdb, "movie": true, "title": f.title, "year": f.year, "overview": f.about, "runtime": (f.seconds + 30) / 60,
        "poster": picture(&f.poster, "w500"), "backdrop": picture(&f.backdrop, "w1280"), "genres": [], "cast": [], "crew": [], "recommendations": [], "collection": [] }))
}

/// The films shown whose title has every word asked for.
pub fn found(s: &Synced, q: &str) -> Vec<Value> {
    let words: Vec<String> = q.to_lowercase().split_whitespace().map(String::from).collect();
    if words.is_empty() || !on(s) { return Vec::new(); }
    films().iter().filter(|f| { let t = f.title.to_lowercase(); words.iter().all(|w| t.contains(w)) }).map(card).collect()
}

pub fn answer(s: &Synced) -> Value {
    let shown = on(s);
    let channels: Vec<Value> = channels().iter().filter(|_| shown).map(|c| json!({ "key": format!("live|{UID}|{}", c.id), "name": c.name, "about": c.about,
        "logo": c.logo, "country": c.country, "language": c.language, "owner": c.owner })).collect();
    let films: Vec<Value> = films().iter().filter(|_| shown).map(card).collect();
    json!({ "on": shown, "chosen": s.settings.get(SETTING).is_some_and(Value::is_boolean), "channels": channels, "films": films })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Every one says who allows it, in whose words, where and when.
    #[test]
    fn nothing_is_there_without_its_owners_permission() {
        let said = |id: &str, words: &str, evidence: &str, checked: &str, url: &str| {
            assert!(words.trim().len() > 15 && evidence.starts_with("http") && checked.len() == 10 && url.starts_with("https://"), "{id}");
        };
        assert_eq!(serde_json::from_str::<Vec<Channel>>(include_str!("free/channels.json")).map(|c| c.len()).map_err(|e| e.to_string()), Ok(channels().len()));
        assert_eq!(serde_json::from_str::<Vec<Film>>(include_str!("free/films.json")).map(|c| c.len()).map_err(|e| e.to_string()), Ok(films().len()));
        for c in channels() { said(&c.id, &c.words, &c.evidence, &c.checked, &c.url); assert!(!c.owner.is_empty() && !c.id.contains('|') && !c.group.is_empty(), "{}", c.id); }
        for f in films() { said(&f.id, &f.words, &f.evidence, &f.checked, &f.url); assert!(f.tmdb > 0 && f.seconds > 0 && !f.licence.is_empty() && !f.licence.contains("NC"), "{}", f.id); }
        assert_eq!(channels().iter().map(|c| &c.id).collect::<HashSet<_>>().len(), channels().len());
        assert_eq!(films().iter().map(|f| f.tmdb).collect::<HashSet<_>>().len(), films().len());
    }

    #[test]
    fn they_give_way_to_a_playlist_unless_asked_to_stay() {
        let mut s = Synced::default();
        assert!(on(&s));
        s.playlists.insert("p".into(), json!({ "enabled": false }));
        assert!(on(&s), "one that is off is none");
        s.playlists.insert("q".into(), json!({ "enabled": true }));
        assert!(!on(&s) && !s.every_playlist().contains_key(UID) && s.a_playlist("q").is_some());
        s.settings.insert(SETTING.into(), json!(true));
        assert!(on(&s));
        s.playlists.clear();
        s.settings.insert(SETTING.into(), json!(false));
        assert!(!on(&s));
    }
}
