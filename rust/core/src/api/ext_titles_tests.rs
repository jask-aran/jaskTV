use super::*;
use crate::link::Link;
use std::path::PathBuf;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("jasktv-ext-{name}-{}-{}", std::process::id(), crate::link::now_ms()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn local_ids_are_stable_and_a_collision_is_refused() {
    for (show, item) in [(false, "tt1"), (true, "tt1"), (false, "custom:film"), (true, "custom:show")] {
        let id = local_id(show, item);
        assert_eq!(id, local_id(show, item), "same kind and id, same local id");
        assert!((LOCAL_BASE..LOCAL_BASE + (1 << 40)).contains(&id) && id < (1 << 53), "{id}");
    }
    assert_ne!(local_id(false, "tt1"), local_id(true, "tt1"));
    assert_ne!(local_id(false, "tt1"), local_id(false, "tt2"));

    // An entry another title already has under that id is never taken over.
    let d = dir("collision");
    let taken = local_id(false, "tt-b");
    let old = json!({ "id": "tt-a", "type": "movie", "name": "Taken" });
    let mut file = std::collections::BTreeMap::new();
    file.insert(taken.to_string(), json!({ "show": false, "item": "tt-a", "imdb": null, "meta": old }));
    std::fs::write(d.join("ext-titles.json"), serde_json::to_string(&file).unwrap()).unwrap();
    let titles = ExtTitles::at(&d);
    assert!(titles.put(false, "tt-b", json!({ "id": "tt-b", "type": "movie", "name": "Other" })).unwrap_err().contains("local id"));
    let kept = titles.get(false, taken).unwrap();
    assert_eq!((kept.item.as_str(), kept.meta["name"].as_str()), ("tt-a", Some("Taken")));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn metadata_alone_gives_details_and_episodes_without_a_tmdb_key() {
    let d = dir("details");
    let titles = ExtTitles::at(&d);
    let meta = json!({
        "id": "tt900", "type": "series", "name": "A Show", "poster": "https://img.example/p.jpg", "background": "https://img.example/b.jpg",
        "description": "Things happen.", "releaseInfo": "2020–2022", "imdbRating": "8.4", "runtime": "45 min", "genres": ["Drama", "Mystery"],
        "imdb_id": "tt900", "cast": ["One", "Two"],
        "videos": [
            { "id": "tt900:1:2", "season": 1, "episode": 2, "name": "Second", "overview": "Two", "thumbnail": "https://img.example/2.jpg", "released": "2020-01-08T00:00:00.000Z" },
            { "id": "tt900:1:1", "season": 1, "episode": 1, "name": "First", "released": "2020-01-01T00:00:00.000Z" }
        ]
    });
    let id = titles.put(true, "tt900", meta).unwrap();
    assert_eq!(id, local_id(true, "tt900"));
    let shown = titles.details(true, id).expect("details from metadata alone");
    assert_eq!((shown["tmdb"].as_i64(), shown["movie"].as_bool(), shown["title"].as_str()), (Some(id), Some(false), Some("A Show")));
    assert_eq!((shown["year"].as_i64(), shown["runtime"].as_i64(), shown["seasons"].as_i64()), (Some(2020), Some(45), Some(1)));
    assert_eq!((shown["poster"].as_str(), shown["backdrop"].as_str(), shown["overview"].as_str()), (Some("https://img.example/p.jpg"), Some("https://img.example/b.jpg"), Some("Things happen.")));
    assert_eq!((shown["tmdbScore"].as_f64(), shown["ratedBy"].as_str(), shown["imdb"].as_str()), (Some(8.4), Some("IMDb"), Some("tt900")));
    assert_eq!(shown["genres"], json!(["Drama", "Mystery"]));
    assert!(shown["cast"].as_array().is_some_and(|c| c.len() == 2 && c[0]["name"] == "One"));
    let eps = titles.episodes(id);
    assert_eq!(eps.len(), 2);
    assert_eq!((eps[0]["season"].as_i64(), eps[0]["episode"].as_i64(), eps[0]["name"].as_str(), eps[0]["airDate"].as_str()), (Some(1), Some(1), Some("First"), Some("2020-01-01")));
    assert_eq!((eps[1]["episode"].as_i64(), eps[1]["still"].as_str()), (Some(2), Some("https://img.example/2.jpg")));
    assert_eq!(titles.stream_ref(true, id), Some(("tt900".to_string(), Some("tt900".to_string()))));
    assert!(titles.details(false, id).is_none());
    // It was written to disk and loads again.
    let again = ExtTitles::at(&d);
    assert_eq!(again.get(true, id).map(|t| t.meta), Some(titles.get(true, id).unwrap().meta));
    assert_eq!(again.episodes(id).len(), 2);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn bad_metadata_is_refused_and_leaves_good_metadata_alone() {
    let d = dir("bad-meta");
    let titles = ExtTitles::at(&d);
    let good = json!({ "id": "tt7", "type": "movie", "name": "Good", "poster": "https://img.example/p.jpg" });
    let id = titles.put(false, "tt7", good.clone()).unwrap();
    let bad = [
        json!(null), json!("text"), json!([]), json!({}), json!({ "name": "  " }), json!({ "name": 7 }),
        json!({ "name": "X", "poster": 5 }), json!({ "name": "X", "videos": "no" }), json!({ "name": "X", "videos": [{ "season": "x" }] }),
        json!({ "name": "X", "genres": "Drama" }), json!({ "name": "X", "type": "series" }),
    ];
    for (n, meta) in bad.iter().enumerate() {
        assert!(titles.put(false, "tt-bad", meta.clone()).is_err(), "bad meta {n}: {meta}");
    }
    assert!(titles.put(false, "tt7", json!({ "name": "Changed", "poster": 9 })).is_err());
    assert_eq!(titles.get(false, id).unwrap().meta, good);
    assert!(titles.put(false, "tt7", json!({ "name": "Changed", "type": "movie" })).is_ok());
    assert!(titles.get(false, id).unwrap().meta["poster"].is_null());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn imported_state_is_kept_signed_out_and_removed_with_its_profile() {
    let d = dir("xp");
    let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
    let titles = ExtTitles::at(&d);
    let meta = json!({ "id": "tt5", "type": "movie", "name": "Film", "poster": "https://img.example/p.jpg",
        "videos": [{ "season": 1, "episode": 1, "name": "Ignored" }] });
    let row = ImportedRow { show: false, item: "tt5".into(), at: None, p: 1000, d: 2000, t: 5000, saved: true, watched: false, meta: meta.clone() };
    titles.remember_with(&link, row, |_| {}).unwrap();
    let key = "p:main|ext|movie|tt5|";
    let v = link.shared("xp", key).expect("kept while signed out");
    assert_eq!((v["p"].as_i64(), v["d"].as_i64(), v["t"].as_i64()), (Some(1000), Some(2000), Some(5000)));
    assert_eq!((v["saved"].as_bool(), v["watched"].as_bool()), (Some(true), Some(false)));
    assert!(v["meta"].get("videos").is_none(), "episode lists stay out of the account record");
    let imported = titles.imported_from(&link, false);
    assert_eq!(imported.len(), 1);
    let local = local_id(false, "tt5");
    assert_eq!((imported[0]["tmdb"].as_i64(), imported[0]["card"]["tmdb"].as_i64()), (Some(local), Some(local)));
    assert_eq!((imported[0]["title"].as_str(), imported[0]["card"]["title"].as_str()), (Some("Film"), Some("Film")));
    assert_eq!((imported[0]["saved"].as_bool(), imported[0]["updated_at"].as_i64()), (Some(true), Some(5000)));

    // An older import neither replaces newer progress nor drops a saved mark.
    let older = ImportedRow { show: false, item: "tt5".into(), at: None, p: 1500, d: 2000, t: 4000, saved: false, watched: false, meta: json!({ "type": "movie", "name": "Old name" }) };
    titles.remember_with(&link, older, |_| {}).unwrap();
    let v = link.shared("xp", key).unwrap();
    assert_eq!((v["p"].as_i64(), v["t"].as_i64(), v["meta"]["name"].as_str()), (Some(1000), Some(5000), Some("Film")));
    // Newer progress advances it and still keeps the saved mark.
    let newer = ImportedRow { show: false, item: "tt5".into(), at: None, p: 1800, d: 2000, t: 6000, saved: false, watched: false, meta: json!({ "type": "movie", "name": "Film" }) };
    titles.remember_with(&link, newer, |_| {}).unwrap();
    let v = link.shared("xp", key).unwrap();
    assert_eq!((v["p"].as_i64(), v["t"].as_i64(), v["saved"].as_bool()), (Some(1800), Some(6000), Some(true)));

    link.forget_profile("main");
    assert!(link.shared("xp", key).is_none(), "a deleted profile's imported state goes with it");
    assert!(titles.imported_from(&link, false).is_empty());
    let _ = std::fs::remove_dir_all(&d);
}
