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

#[test]
fn a_title_imported_elsewhere_opens_and_plays_from_its_synced_row() {
    let d = dir("xp-fallback");
    let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
    let meta = json!({ "id": "tt42", "type": "series", "name": "Far Show", "poster": "https://img.example/f.jpg" });
    let row = ImportedRow { show: true, item: "tt42".into(), at: Some((1, 2)), p: 1000, d: 2000, t: 7000, saved: true, watched: false, meta };
    ExtTitles::at(&d.join("phone")).remember_with(&link, row, |_| {}).unwrap();
    let tv = ExtTitles::at(&d.join("tv"));
    let local = local_id(true, "tt42");
    assert!(tv.get(true, local).is_none(), "the TV has no cached metadata file");
    let page = tv.details(true, local).expect("a minimal page from the synced row");
    assert_eq!((page["tmdb"].as_i64(), page["title"].as_str(), page["poster"].as_str()), (Some(local), Some("Far Show"), Some("https://img.example/f.jpg")));
    assert_eq!(tv.stream_ref(true, local), Some(("tt42".to_string(), Some("tt42".to_string()))));
    assert!(tv.details(false, local).is_none(), "a show is not a film");
    assert!(tv.episodes(local).is_empty(), "the compact imported row carries no episode list");
    // Episodes arrive from the row's metadata too when it has any.
    let show = "tt43";
    link.put_record("xp", &format!("p:main|ext|series|{show}|1:1"), json!({
        "p": 0, "d": 0, "t": 1, "saved": true, "watched": false,
        "meta": { "id": show, "type": "series", "name": "Episodes", "videos": [{ "season": 1, "episode": 1, "name": "One" }] }
    })).unwrap();
    let tv2 = ExtTitles::at(&d.join("tv2"));
    let eps = tv2.episodes(local_id(true, show));
    assert_eq!((eps.len(), eps[0]["name"].as_str()), (1, Some("One")));
    drop(link);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn each_title_is_saved_in_its_own_file_and_not_the_whole_registry() {
    let d = dir("per-title");
    let titles = ExtTitles::at(&d);
    let one = titles.put(false, "tt1", json!({ "id": "tt1", "type": "movie", "name": "One" })).unwrap();
    let two = titles.put(false, "tt2", json!({ "id": "tt2", "type": "movie", "name": "Two" })).unwrap();
    let folder = d.join("ext-titles");
    let mut names: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut want = vec![format!("{one}.json"), format!("{two}.json")];
    want.sort();
    assert_eq!(names, want, "one file per title");
    let first = folder.join(format!("{one}.json"));
    let before = std::fs::read(&first).unwrap();
    let stamp = std::fs::metadata(&first).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    titles.put(false, "tt2", json!({ "id": "tt2", "type": "movie", "name": "Two again" })).unwrap();
    assert_eq!(std::fs::read(&first).unwrap(), before, "updating another title leaves this one's file alone");
    assert_eq!(std::fs::metadata(&first).unwrap().modified().unwrap(), stamp, "not rewritten or fsynced");
    let again = ExtTitles::at(&d);
    assert_eq!(again.get(false, two).unwrap().meta["name"].as_str(), Some("Two again"));
    assert_eq!(again.get(false, one).unwrap().meta["name"].as_str(), Some("One"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn xp_lookups_copy_only_the_matching_row_not_every_synced_one() {
    let d = dir("xp-copies");
    let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
    let item = "perf-film-42";
    for i in 0..20 {
        link.put_record("xp", &format!("p:other|ext|movie|tt-perf-{i}|"), json!({
            "p": 1, "d": 2, "t": i, "saved": false, "watched": false,
            "meta": { "id": format!("tt-perf-{i}"), "type": "movie", "name": format!("Other {i}") }
        })).unwrap();
        link.put_record("st", &format!("perf-setting-{i}"), json!({ "text": "unrelated" })).unwrap();
    }
    link.put_record("xp", &format!("p:main|ext|movie|{item}|"), json!({
        "p": 1, "d": 2, "t": 5, "saved": false, "watched": false,
        "meta": { "id": item, "type": "movie", "name": "Only Film" }
    })).unwrap();
    let tv = ExtTitles::at(&d.join("tv"));
    let local = local_id(false, item);
    let _ = count_xp_clones(true);
    assert_eq!(tv.details(false, local).expect("details from the synced row")["title"], "Only Film");
    assert_eq!(count_xp_clones(false), 1, "details copied only the matching title, not every unrelated synced row");
    let _ = count_xp_clones(true);
    assert_eq!(tv.stream_ref(false, local), Some((item.to_string(), None)));
    assert_eq!(count_xp_clones(false), 1, "stream_ref copied only the matching title");
    let series = "perf-show-42";
    link.put_record("xp", &format!("p:main|ext|series|{series}|1:1"), json!({
        "p": 0, "d": 0, "t": 3, "saved": false, "watched": false,
        "meta": { "id": series, "type": "series", "name": "Only Show", "videos": [{ "season": 1, "episode": 1, "name": "One" }] }
    })).unwrap();
    let _ = count_xp_clones(true);
    assert_eq!(tv.episodes(local_id(true, series)).len(), 1);
    assert_eq!(count_xp_clones(false), 1, "episodes scanned once and copied only the matching title");
    drop(link);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn imported_rows_copy_only_the_active_profiles_imported_rows() {
    let d = dir("import-copies");
    let link = Link::load(d.join("state.json"), "", 7000, "full", vec![]);
    for i in 0..20 {
        link.put_record("xp", &format!("p:other|ext|movie|tt-perf-other-{i}|"), json!({
            "p": 1, "d": 2, "t": i, "saved": false, "watched": false,
            "meta": { "id": format!("tt-perf-other-{i}"), "type": "movie", "name": format!("Other {i}") }
        })).unwrap();
        link.put_record("st", &format!("p:main|ext|movie|tt-perf-setting-{i}|"), json!({ "text": "unrelated" })).unwrap();
    }
    for (item, at) in [("perf-a", 10), ("perf-b", 20)] {
        link.put_record("xp", &format!("p:main|ext|movie|{item}|"), json!({
            "p": 1, "d": 2, "t": at, "saved": false, "watched": false,
            "meta": { "id": item, "type": "movie", "name": item }
        })).unwrap();
    }
    let titles = ExtTitles::at(&d.join("titles"));
    let _ = count_xp_clones(true);
    let rows = titles.imported_from(&link, false);
    assert_eq!(rows.len(), 2);
    assert_eq!(count_xp_clones(false), 2, "imported() copied only the active profile's imported rows, not other profiles or settings");
    drop(link);
    let _ = std::fs::remove_dir_all(&d);
}


#[test]
fn saving_previews_copies_no_stored_preview_title() {
    let d = dir("preview-clones");
    let titles = ExtTitles::at(&d);
    let first: Vec<(bool, String, Value)> = (0..40).map(|i| {
        let item = format!("tt-prev-{i}");
        (false, item.clone(), json!({ "id": item, "type": "movie", "name": format!("Film {i}") }))
    }).collect();
    assert!(titles.put_previews(first).iter().all(|r| r.is_ok()));
    let _ = count_title_clones(true);
    let added = titles.put_previews(vec![(false, "tt-prev-new".into(), json!({ "id": "tt-prev-new", "type": "movie", "name": "New Film" }))]);
    assert_eq!(added, vec![Ok(local_id(false, "tt-prev-new"))]);
    assert_eq!(count_title_clones(false), 0, "saving a page's previews copied the stored preview titles");
    assert_eq!(titles.get(false, local_id(false, "tt-prev-0")).map(|t| t.meta["name"].clone()), Some(json!("Film 0")));
    assert_eq!(titles.get(false, local_id(false, "tt-prev-new")).map(|t| t.meta["name"].clone()), Some(json!("New Film")));
    let saved: Value = serde_json::from_slice(&std::fs::read(d.join("ext-previews.json")).unwrap()).unwrap();
    assert_eq!(saved["rows"].as_array().unwrap().len(), 41, "all previews are written in the batch file");
    assert_eq!(saved["rows"][0][1]["meta"]["name"], json!("Film 0"), "the file keeps the same shape");
    let reloaded = ExtTitles::at(&d);
    assert_eq!(reloaded.get(false, local_id(false, "tt-prev-new")).map(|t| t.meta["name"].clone()), Some(json!("New Film")));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_card_is_made_from_stored_metadata_without_copying_it() {
    let d = dir("card");
    let titles = ExtTitles::at(&d);
    let meta = json!({
        "id": "tt-card", "type": "movie", "name": "Card Film", "poster": "https://img.example/p.jpg",
        "background": "https://img.example/b.jpg", "description": "About it", "releaseInfo": "2024",
        "imdbRating": "11", "rating": 7.5, "genres": ["Drama"], "language": "en",
        "imdb_id": "tt-card", "originalTitle": "Card Original"
    });
    let local = titles.put(false, "tt-card", meta).unwrap();
    let _ = count_title_clones(true);
    let card = titles.card(false, local).expect("a card from the stored title");
    assert_eq!(count_title_clones(false), 0, "making a card copied the stored title");
    assert_eq!(card["title"].as_str(), Some("Card Film"));
    assert_eq!(card["poster"].as_str(), Some("https://img.example/p.jpg"));
    assert_eq!(card["rating"].as_f64(), Some(7.5), "the page's rating falls back when IMDb is out of range");
    assert_eq!(card["overview"].as_str(), Some("About it"));
    assert_eq!(card["genres"], json!(["Drama"]));
    assert_eq!(card["originalLanguage"].as_str(), Some("en"));
    assert_eq!(card["originalTitle"].as_str(), Some("Card Original"));
    let _ = std::fs::remove_dir_all(&d);
}


#[test]
fn stored_titles_are_read_for_details_streams_and_episodes_without_copying_the_title() {
    let d = dir("stored-reads");
    let titles = ExtTitles::at(&d);
    let local = titles.put(true, "tt1234567", json!({
        "id": "tt1234567", "type": "series", "name": "Stored", "imdb_id": "tt1234567",
        "videos": [{ "season": 1, "episode": 1, "name": "One" }]
    })).unwrap();
    let _ = count_title_clones(true);
    assert_eq!(titles.details(true, local).expect("details in place")["title"], "Stored");
    assert_eq!(titles.stream_ref(true, local), Some(("tt1234567".to_string(), Some("tt1234567".to_string()))));
    assert_eq!(titles.episodes(local).len(), 1);
    assert_eq!(count_title_clones(false), 0, "details, stream_ref and episodes copied the stored title");
    let _ = std::fs::remove_dir_all(&d);
}
