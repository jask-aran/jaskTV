//! Answers made up in the shape AniList and TMDB give them (AniList's fields as recorded on 2026-12-30). No network.
use super::*;
use crate::media::{Media, MediaFile};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const IDS: &str = r#"[{"anilist_id":16498,"themoviedb_id":{"tv":1429},"season":{"tmdb":1}},{"anilist_id":20958,"themoviedb_id":{"tv":1429},"season":{"tmdb":2}},
 {"anilist_id":113415,"themoviedb_id":{"tv":95479},"season":{"tmdb":1}},{"anilist_id":145064,"themoviedb_id":{"tv":95479},"season":{"tmdb":2}},
 {"anilist_id":131573,"themoviedb_id":{"movie":[810693]}},{"anilist_id":20954,"themoviedb_id":{"movie":[378064]}}]"#;

fn title(id: i64, format: &str, eps: i64, start: &str, end: &str, [romaji, english, native]: [&str; 3], others: &[&str], joined: &[(&str, i64, &str)]) -> Value {
    let date = |d: &str| { let p: Vec<i64> = d.split('-').map(|n| n.parse().unwrap()).collect(); json!({ "year": p[0], "month": p[1], "day": p[2] }) };
    json!({ "id": id, "type": "ANIME", "format": format, "status": "FINISHED", "episodes": eps, "duration": 24, "isAdult": false, "countryOfOrigin": "JP", "averageScore": 84, "siteUrl": format!("https://anilist.co/anime/{id}"),
        "title": { "romaji": romaji, "english": english, "native": native }, "synonyms": others, "startDate": date(start), "endDate": date(end), "description": "It <i>begins</i>.<br><br>(Source: Somewhere)",
        "genres": ["Action"], "coverImage": { "large": "https://pictures.example/a.jpg" }, "bannerImage": null, "studios": { "nodes": [{ "name": "A Studio" }] }, "nextAiringEpisode": null,
        "relations": { "edges": joined.iter().map(|(kind, id, format)| json!({ "relationType": kind, "node": { "id": id, "type": "ANIME", "format": format } })).collect::<Vec<_>>() } })
}

fn titles() -> Vec<Value> {
    vec![
        title(16498, "TV", 25, "2013-04-07", "2013-09-29", ["Shingeki no Kyojin", "Attack on Titan", "進撃の巨人"], &["SnK"], &[("SEQUEL", 20958, "TV")]),
        title(20958, "TV", 12, "2017-04-01", "2017-06-17", ["Shingeki no Kyojin Season 2", "Attack on Titan Season 2", "進撃の巨人 Season２"], &["SnK 2", "Attack on Titan Wit Arc"], &[("PREQUEL", 16498, "TV")]),
        title(113415, "TV", 24, "2020-10-03", "2021-03-27", ["Jujutsu Kaisen", "JUJUTSU KAISEN", "呪術廻戦"], &["JJK"], &[("PREQUEL", 131573, "MOVIE"), ("SEQUEL", 145064, "TV"), ("OTHER", 147463, "ONA")]),
        title(145064, "TV", 23, "2023-07-06", "2023-12-28", ["Jujutsu Kaisen 2nd Season", "JUJUTSU KAISEN Season 2", "呪術廻戦 第2期"], &[], &[("PREQUEL", 113415, "TV")]),
        title(131573, "MOVIE", 1, "2021-12-24", "2021-12-24", ["Jujutsu Kaisen 0", "JUJUTSU KAISEN 0", "呪術廻戦 0"], &["Jujutsu Kaisen Movie"], &[("SEQUEL", 113415, "TV")]),
        title(900, "OVA", 2, "1994-05-01", "1994-08-01", ["Dareka no Yume", "", "誰かの夢"], &[], &[]),
        title(120, "TV", 26, "2001-07-05", "2001-12-27", ["Fruits Basket", "Fruits Basket", "フルーツバスケット"], &["Furuba"], &[]),
        title(105334, "TV", 25, "2019-04-06", "2019-09-21", ["Fruits Basket: 1st Season", "Fruits Basket (2019)", "フルーツバスケット 1st Season"], &["Furuba"], &[]),
    ]
}

/// AniList as it answers a search (its words in any order, anything near) and a list of ids.
fn anilist(q: &Value) -> ask::Reply {
    let vars = q["variables"].as_object().unwrap();
    let data: serde_json::Map<String, Value> = vars.iter().map(|(k, v)| {
        if k == "ids" { return ("Page".into(), json!({ "media": titles().into_iter().filter(|m| v.as_array().unwrap().contains(&m["id"])).collect::<Vec<_>>() })); }
        let asked = names::plain(v.as_str().unwrap());
        let near = |m: &Value| names::titles(m).into_iter().chain(m["synonyms"].as_array().unwrap().iter().filter_map(Value::as_str)).any(|t| asked.split(' ').any(|w| w.len() > 3 && names::plain(t).contains(w)));
        (k.clone(), json!({ "media": titles().into_iter().filter(near).collect::<Vec<_>>() }))
    }).collect();
    ask::Reply { status: 200, limit: Some(30), left: Some(29), wait: None, body: json!({ "data": data }) }
}

/// Weekly episodes from a day in 2013 on, as TMDB has a season.
fn season(first: i64, runs: &[(i64, &str)]) -> Value {
    let mut n = first - 1;
    let eps: Vec<Value> = runs.iter().flat_map(|(count, start)| { let d = tmdb_day(&json!(start)).unwrap(); (0..*count).map(move |i| d + i * 7) }).map(|d| {
        n += 1;
        let (y, m, d) = jasktv_engine::live::events::date(d);
        json!({ "episode_number": n, "name": format!("Episode {n}"), "air_date": format!("{y}-{m:02}-{d:02}") })
    }).collect();
    json!({ "episodes": eps })
}

/// TMDB, whose search knows no Japanese name.
fn tmdb(path: &str, q: &str) -> Option<Value> {
    let show = |id: i64, name: &str, first: &str, seasons: Value| json!({ "id": id, "name": name, "first_air_date": first, "poster_path": "/p.jpg", "genres": [{ "id": 16, "name": "Animation" }], "original_language": "ja", "seasons": seasons });
    let q = q.to_lowercase();
    // An arc by its own name: TMDB gives the show.
    if path == "search/tv" && q.contains("wit+arc") || q.contains("wit%20arc") { return Some(json!({ "results": [{ "id": 1429, "name": "Attack on Titan", "original_name": "進撃の巨人", "original_language": "ja", "genre_ids": [16], "first_air_date": "2013-04-07" }] })); }
    Some(match path {
        "search/tv" => json!({ "results": if q.contains("attack") { vec![json!({ "id": 1429, "name": "Attack on Titan", "first_air_date": "2013-04-07" })] } else if q.contains("second") { vec![json!({ "id": 5, "name": "The Second Wife", "first_air_date": "1990-01-01" })] } else { vec![] } }),
        "search/movie" => json!({ "results": [] }),
        "tv/1429" => show(1429, "Attack on Titan", "2013-04-07", json!([{ "season_number": 0, "episode_count": 9, "air_date": "2013-12-01" }, { "season_number": 1, "episode_count": 25, "air_date": "2013-04-07" }, { "season_number": 2, "episode_count": 12, "air_date": "2017-04-01" }])),
        "tv/1429/season/1" => season(1, &[(25, "2013-04-07")]),
        "tv/1429/season/2" => season(1, &[(12, "2017-04-01")]),
        // All in one season, though the list says two.
        "tv/95479" => show(95479, "Jujutsu Kaisen", "2020-10-03", json!([{ "season_number": 1, "episode_count": 47, "air_date": "2020-10-03" }])),
        "tv/95479/season/1" => season(1, &[(24, "2020-10-03"), (23, "2023-07-06")]),
        "movie/810693" => json!({ "id": 810693, "title": "Jujutsu Kaisen 0", "release_date": "2021-12-24" }),
        "tv/5" | "movie/7" => json!({ "id": 7, "name": "Another", "title": "Another" }),
        _ => return None,
    })
}

struct Rig { at: PathBuf, media: Media }

impl Rig {
    fn new(name: &str, files: &[&str]) -> Self {
        let at = std::env::temp_dir().join(format!("jasktv-anime-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        let rig = Rig { media: Media::new(&at.join("data")), at };
        for f in files { rig.put(f); }
        for (dir, kind) in [("shows", "shows"), ("films", "movies")] {
            std::fs::create_dir_all(rig.at.join(dir)).unwrap();
            rig.media.add_folder(rig.at.join(dir).to_str().unwrap(), kind).unwrap();
        }
        rig
    }
    fn put(&self, f: &str) {
        let p = self.at.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::File::create(p).unwrap().set_len(60 << 20).unwrap();
    }
    fn anime(&self, post: impl Fn(&Value) -> ask::Reply + Send + Sync + 'static) -> Arc<Anime> {
        Anime::with(self.at.join("anilist"), ask::Queue::new(Box::new(post), Duration::ZERO), Box::new(|_| list::Fetched::New { from: Box::new(IDS.as_bytes()), tag: "a".into() }))
    }
    fn file(&self, part: &str) -> MediaFile { self.media.list_full().into_iter().find(|f| f.path.contains(part)).unwrap_or_else(|| panic!("no {part}")) }
    /// What it is, and where.
    fn is(&self, part: &str) -> (Option<i64>, Option<i32>, Option<i32>) { let f = self.file(part); (f.tmdb, f.season, f.episode) }
}

impl Drop for Rig {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.at); }
}

#[test]
fn files_tmdb_has_no_name_for_land_in_their_show() {
    let r = Rig::new("land", &["shows/Shingeki no Kyojin/[Group] Shingeki no Kyojin - 05 [1080p].mkv", "shows/Shingeki no Kyojin/[Group] Shingeki no Kyojin - 30 [1080p].mkv", "shows/Shingeki no Kyojin/[Group] Shingeki no Kyojin - 60.mkv",
        "shows/Shingeki no Kyojin Season 2/[Group] Shingeki no Kyojin Season 2 - 07.mkv", "shows/SnK S2/[Other] Shingeki no Kyojin S2 - 28.mkv", "shows/Jujutsu Kaisen 2nd Season/Jujutsu Kaisen 2nd Season - 03.mkv",
        "shows/Attack on Titan/Attack on Titan S01E02.mkv", "films/Jujutsu Kaisen - Movie 01 - Jujutsu Kaisen 0.mkv"]);
    let a = r.anime(anilist);
    r.media.scan(&tmdb, &a);
    assert_eq!(r.is("Kyojin - 05"), (Some(1429), Some(1), Some(5)), "a Japanese name");
    assert_eq!(r.is("Kyojin - 30"), (Some(1429), Some(2), Some(5)), "counted on from the first season");
    assert_eq!(r.is("Kyojin - 60"), (None, Some(1), Some(60)), "more than there are");
    assert_eq!(r.is("Season 2 - 07"), (Some(1429), Some(2), Some(7)), "a season as a title of its own");
    assert_eq!(r.is("S2 - 28"), (Some(1429), Some(2), Some(3)), "and counted on");
    assert_eq!(r.is("2nd Season - 03"), (Some(95479), Some(1), Some(27)), "where TMDB has it, not where the list says");
    assert_eq!(r.file("Kyojin - 30").ep_title.as_deref(), Some("Episode 5"));
    let by_tmdb = r.file("S01E02");
    assert_eq!((by_tmdb.tmdb, by_tmdb.anilist, by_tmdb.unsure), (Some(1429), None, false), "TMDB's own finds aren't asked about");
    assert_eq!(r.is("Movie 01").0, Some(810693));
    // The next scan reads the names again, and a new episode finds its own place.
    r.put("shows/Shingeki no Kyojin/[Group] Shingeki no Kyojin - 31.mkv");
    r.media.scan(&tmdb, &a);
    assert_eq!((r.is("Kyojin - 30"), r.is("Kyojin - 31")), ((Some(1429), Some(2), Some(5)), (Some(1429), Some(2), Some(6))));
}

#[test]
fn a_file_identified_before_is_left_alone_even_where_it_looks_wrong() {
    let r = Rig::new("before", &["shows/Jujutsu Kaisen Second Season/Jujutsu Kaisen Second Season - 01.mkv", "shows/Shingeki no Kyojin/Shingeki no Kyojin - 30.mkv"]);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let a = r.anime(move |q| { count.fetch_add(1, Ordering::SeqCst); anilist(q) });
    // A library as the version before kept it: matched by TMDB's search, one of them wrongly, and nothing said of AniList.
    r.media.scan(&|_, _| None, &a);
    let mut held = serde_json::to_value(r.media.list_full()).unwrap();
    for f in held.as_array_mut().unwrap() {
        let f = f.as_object_mut().unwrap();
        for k in ["anilist", "named", "unsure"] { f.remove(k); }
        f.insert("tmdb".into(), json!(if f["path"].as_str().unwrap().contains("Second") { 5 } else { 1429 }));
        f.insert("title".into(), json!("As it was"));
        f.insert("details".into(), json!(true));
        f.insert("meta_version".into(), json!(1));
    }
    std::fs::create_dir_all(r.at.join("data")).unwrap();
    let folders = serde_json::to_value(r.media.folders()).unwrap();
    std::fs::write(r.at.join("data/media.json"), json!({ "files": held, "folders": folders, "scanned": 1 }).to_string()).unwrap();
    let again = Media::new(&r.at.join("data"));
    let before = serde_json::to_value(again.list_full()).unwrap();
    assert_eq!(before.as_array().unwrap().len(), 2);
    again.scan(&tmdb, &a);
    let by_path = |v: &Value| { let mut a = v.as_array().unwrap().clone(); a.sort_by_key(|f| f["path"].to_string()); a };
    let mut after = by_path(&serde_json::to_value(again.list_full()).unwrap());
    // Intro detection is its own matter.
    for (a, b) in after.iter_mut().zip(by_path(&before)) { for k in ["intro", "credits", "duration", "skips"] { a[k] = b[k].clone(); } }
    assert_eq!(after, by_path(&before));
    assert_eq!(asked.load(Ordering::SeqCst), 0, "and AniList isn't asked");
}

#[test]
fn a_near_miss_stays_as_it_is_and_what_tmdb_hasnt_gets_a_card() {
    let r = Rig::new("miss", &["shows/Shingeki no Kyoto/Shingeki no Kyoto - 01.mkv", "shows/Furuba/Furuba - 02.mkv", "shows/Fruits Baskets/Fruits Baskets - 01.mkv", "shows/Dareka no Yume/Dareka no Yume - 02.mkv", "shows/Dareka no Yume/Dareka no Yume - 09.mkv",
        "films/Shingeki no Kyojin (2013).mkv", "films/Jujutsu Kaisen 0 (1999).mkv"]);
    r.media.scan(&tmdb, &r.anime(anilist));
    for f in ["Kyoto", "Furuba", "Baskets", "Yume - 09", "Kyojin (2013)", "0 (1999)"] {
        let f = r.file(f);
        assert_eq!((f.tmdb, f.anilist, f.title), (None, None, None), "{}", f.guess_title);
    }
    let own = r.file("Yume - 02");
    assert_eq!((own.tmdb, own.anilist, own.title.as_deref(), own.year, own.overview.as_deref(), own.poster.as_deref()), (None, Some(900), Some("Dareka no Yume"), Some(1994), Some("It begins."), Some("https://pictures.example/a.jpg")));
    assert!(r.media.titles(None, 40).0.iter().all(|t| t["title"] != "Dareka no Yume" || t["known"] == false));
}

#[test]
fn a_match_made_by_hand_stands_and_one_made_later_counts_as_the_name_does() {
    let r = Rig::new("hand", &["shows/Shingeki no Kyojin/Shingeki no Kyojin - 30.mkv"]);
    let away = r.anime(|_| ask::Reply::default());
    r.media.scan(&tmdb, &away);
    let id = r.file("- 30").id;
    r.media.set_match(&id, "tv", 5, &tmdb).unwrap();
    let hand = || { let f = r.file("- 30"); (f.manual, f.title.clone(), f.season, f.episode, f.anilist) };
    let a = r.anime(anilist);
    r.media.scan(&tmdb, &a);
    assert_eq!(hand(), (true, Some("Another".into()), Some(1), Some(30), None));
    // Undone, AniList is asked; set by hand over that, the name's own numbers are back.
    r.media.unmatch(&id);
    r.media.scan(&tmdb, &a);
    assert_eq!(r.is("- 30"), (Some(1429), Some(2), Some(5)));
    r.media.set_match(&id, "tv", 5, &tmdb).unwrap();
    assert_eq!(hand(), (true, Some("Another".into()), Some(1), Some(30), None));
}

#[test]
fn without_the_internet_nothing_changes_and_it_is_asked_later() {
    let r = Rig::new("away", &["shows/Shingeki no Kyojin/Shingeki no Kyojin - 05.mkv"]);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let on = Arc::new(AtomicBool::new(false));
    let up = on.clone();
    let post = move |q: &Value| { count.fetch_add(1, Ordering::SeqCst); if up.load(Ordering::SeqCst) { anilist(q) } else { ask::Reply { status: 429, wait: Some(1), ..Default::default() } } };
    let a = r.anime(post);
    // TMDB away: a name it may well know isn't AniList's to say.
    r.media.scan(&|_, _| None, &a);
    assert_eq!((r.is("- 05").0, asked.load(Ordering::SeqCst)), (None, 0));
    // AniList's limit: the page is told when, and the scan waits it out.
    assert_eq!(a.page(true, 1429, || tmdb("tv/1429", "")), json!({ "later": 1 }));
    on.store(true, Ordering::SeqCst);
    r.media.scan(&tmdb, &a);
    assert_eq!(r.is("- 05"), (Some(1429), Some(1), Some(5)));
    // No list, no answer: it isn't the same as not being an anime.
    let none = Anime::with(r.at.join("none"), ask::Queue::new(Box::new(anilist), Duration::ZERO), Box::new(|_| list::Fetched::Failed));
    assert_eq!(none.page(true, 1429, || None), json!({ "later": 600 }));
}

#[test]
fn what_tmdb_gave_that_plainly_isnt_it_is_put_right_only_by_a_proper_name() {
    let r = Rig::new("wrong", &["shows/Jujutsu Kaisen Second Season/Jujutsu Kaisen Second Season - 01.mkv", "shows/A Second Season of Nothing/A Second Season of Nothing - 01.mkv"]);
    r.media.scan(&tmdb, &r.anime(anilist));
    assert_eq!(r.is("Kaisen Second"), (Some(95479), Some(1), Some(25)));
    assert_eq!(r.is("of Nothing").0, Some(5), "left as TMDB had it");
}

#[test]
fn an_arc_with_a_name_of_its_own_isnt_the_shows_first_season() {
    let r = Rig::new("arc", &["shows/Attack on Titan Wit Arc/Attack on Titan Wit Arc - 02.mkv", "shows/Attack on Titan Wit Arcs/Attack on Titan Wit Arcs - 02.mkv"]);
    r.media.scan(&tmdb, &r.anime(anilist));
    assert_eq!(r.is("Arc - 02"), (Some(1429), Some(2), Some(2)));
    assert_eq!(r.is("Arcs - 02"), (Some(1429), Some(1), Some(2)), "AniList has none of that name: as TMDB had it");
}

#[test]
fn a_page_has_its_parts_in_order_with_tmdbs_seasons() {
    let r = Rig::new("page", &[]);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let a = r.anime(move |q| { count.fetch_add(1, Ordering::SeqCst); anilist(q) });
    let v = a.page(true, 95479, || tmdb("tv/95479", ""));
    let parts: Vec<_> = v["parts"].as_array().unwrap().iter().map(|p| (p["title"].as_str().unwrap(), p["kind"].as_str().unwrap(), p["here"] == true, p["season"]["from"].as_i64(), p["season"]["to"].as_i64())).collect();
    assert_eq!(parts, [("JUJUTSU KAISEN", "Series", true, Some(1), Some(24)), ("JUJUTSU KAISEN 0", "Movie", false, None, None), ("JUJUTSU KAISEN Season 2", "Series", true, Some(25), Some(47))]);
    assert_eq!((&v["before"], &v["after"], &v["studio"], &v["score"], &v["parts"][1]["tmdb"]), (&json!([131573]), &json!([]), &json!("A Studio"), &json!(84), &json!({ "show": false, "id": 810693 })));
    assert_eq!(v["next"], Value::Null);
    let asks = asked.load(Ordering::SeqCst);
    a.page(true, 95479, || None);
    assert_eq!(asked.load(Ordering::SeqCst), asks, "kept");
    assert_eq!(a.page(true, 1396, || Some(json!({ "genres": [{ "id": 18 }], "original_language": "en" }))), json!({}), "not an anime");
    assert_eq!(asked.load(Ordering::SeqCst), asks, "and AniList isn't asked about it");
}

/// A page of cards is one question, and a card's score is the one its page has.
#[test]
fn cards_scores_are_asked_for_together_and_kept() {
    let rig = Rig::new("scores", &[]);
    let asked = Arc::new(AtomicUsize::new(0));
    let (count, down) = (asked.clone(), Arc::new(AtomicBool::new(false)));
    let closed = down.clone();
    let anime = rig.anime(move |q| {
        if closed.load(Ordering::SeqCst) { return ask::Reply { status: 500, ..Default::default() }; }
        count.fetch_add(1, Ordering::SeqCst);
        let mut r = anilist(q);
        // The second season's is another.
        for m in r.body["data"]["Page"]["media"].as_array_mut().into_iter().flatten() { if m["id"] == 20958 { m["averageScore"] = json!(70); } }
        r
    });
    let ask = |keys: &[&str]| anime.scores(&keys.iter().map(|k| k.to_string()).collect::<Vec<_>>());
    let all = json!({ "show:1429": 84, "movie:810693": 84, "show:7": null });
    assert_eq!(ask(&["show:1429", "movie:810693", "show:7", "nonsense"]), all);
    assert_eq!(ask(&["show:1429", "movie:810693", "show:7"]), all);
    assert_eq!((asked.load(Ordering::SeqCst), anime.known_scores()), (1, all));
    assert_eq!(anime.page(true, 1429, || tmdb("tv/1429", ""))["score"], 84);
    down.store(true, Ordering::SeqCst);
    assert_eq!(ask(&["show:95479", "show:1429"]), json!({ "show:1429": 84 }), "one that couldn't be asked about isn't said to have none");
}
