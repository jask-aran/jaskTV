//! Using jaskTV without an account, then signing in, up or out: nothing made here is lost, and an account's things don't
//! reach another. The account server here keeps records as the real one does (jask-accounts, server/account.ts).
use super::*;
use jasktv_engine::account::User;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};

const KEY: AccountKey = [7u8; 32];
const HOUR: i64 = 3_600_000;

#[derive(Default)]
struct Account {
    /// By id: stamp, data, seq.
    records: BTreeMap<String, (String, String, i64)>,
    seq: i64,
    /// Answers nothing, as without the internet.
    down: bool,
    /// Answers every write with this status (402: its plan has ended).
    ended: Option<u16>,
    /// Records it won't have.
    refuses: Vec<(&'static str, &'static str)>,
    /// Tokens signed out, and those it no longer knows.
    left: Vec<String>,
    unknown: Vec<String>,
    /// How many records were written to it.
    asked: usize,
}

#[derive(Clone)]
struct Server { url: String, at: Arc<Mutex<Account>> }

impl Server {
    fn new() -> Server {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = Server { url, at: Default::default() };
        let at = server.at.clone();
        std::thread::spawn(move || for stream in listener.incoming() { let _ = answer(stream.unwrap(), &at); });
        server
    }
    fn set(&self, f: impl FnOnce(&mut Account)) { f(&mut self.at.lock().unwrap()) }
    /// Another device wrote this `ago` ms ago.
    fn has(&self, coll: &str, key: &str, value: Option<serde_json::Value>, ago: i64) {
        let r = records::seal(&KEY, coll, key, &format!("{:013}-0000-elsewher", now_ms() - ago), value);
        self.set(|a| { a.seq += 1; a.records.insert(r.id, (r.stamp, r.data, a.seq)); });
    }
    /// What the account holds now.
    fn get(&self, coll: &str, key: &str) -> Option<serde_json::Value> {
        let id = records::id_of(&KEY, coll, key);
        let a = self.at.lock().unwrap();
        let (stamp, data, seq) = a.records.get(&id)?.clone();
        records::open(&KEY, &records::WireRecord { id, stamp, data, seq })?.value
    }
}

fn answer(mut stream: std::net::TcpStream, at: &Mutex<Account>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let (mut lines, mut length) = (Vec::new(), 0);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() { break; }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") { length = v.trim().parse().unwrap(); }
        lines.push(line.trim().to_string());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let mut a = at.lock().unwrap();
    if a.down || lines.is_empty() { return Ok(()); }
    let token = lines.iter().find_map(|l| l.strip_prefix("Authorization: Bearer ")).unwrap_or("").to_string();
    let (status, reply) = if a.left.contains(&token) || a.unknown.contains(&token) {
        (401, json!({ "error": "signed_out", "message": "This device was signed out" }))
    } else if lines[0].contains("/v1/auth/signout") {
        a.left.push(token);
        (200, json!({ "ok": true }))
    } else if lines[0].starts_with("GET /v2/records") {
        let since: i64 = lines[0].split("since=").nth(1).unwrap().split('&').next().unwrap().parse().unwrap();
        let mut list: Vec<_> = a.records.iter().filter(|(_, r)| r.2 > since).map(|(id, r)| json!({ "id": id, "stamp": r.0, "data": r.1, "seq": r.2 })).collect();
        list.sort_by_key(|r| r["seq"].as_i64());
        (200, json!({ "seq": a.seq, "records": list, "more": false, "now": now_ms() }))
    } else if let Some(status) = a.ended {
        (status, json!({ "error": "no_plan", "message": "jaskTV Premium has ended. New changes stay on this device." }))
    } else {
        let sent: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let no: Vec<String> = a.refuses.iter().map(|(c, k)| records::id_of(&KEY, c, k)).collect();
        let (mut accepted, mut stale, mut rejected) = (vec![], vec![], vec![]);
        for r in sent["records"].as_array().unwrap() {
            let (id, stamp) = (r["id"].as_str().unwrap().to_string(), r["stamp"].as_str().unwrap().to_string());
            a.asked += 1;
            if no.contains(&id) { rejected.push(json!({ "id": id, "reason": "Bad record data" })); continue; }
            if let Some(cur) = a.records.get(&id).filter(|c| c.0 >= stamp) {
                if cur.0 == stamp { accepted.push(json!({ "id": id, "seq": cur.2 })); } else { stale.push(json!({ "id": id, "stamp": cur.0, "data": cur.1, "seq": cur.2 })); }
                continue;
            }
            a.seq += 1;
            let seq = a.seq;
            accepted.push(json!({ "id": id, "seq": seq }));
            a.records.insert(id, (stamp, r["data"].as_str().unwrap().into(), seq));
        }
        (200, json!({ "seq": a.seq, "accepted": accepted, "stale": stale, "rejected": rejected, "now": now_ms() }))
    };
    let reply = reply.to_string();
    write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len())
}

/// A device that has never signed in, and its folder, which goes with it.
struct Device { link: Arc<Link>, dir: PathBuf, url: String }

impl Device {
    fn new(name: &str, server: &Server) -> Device {
        let dir = std::env::temp_dir().join(format!("jasktv-sign-in-{name}-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        Device { link: Link::load(dir.join("jasktv-core-state.json"), &server.url, 7000, "full", vec![]), dir, url: server.url.clone() }
    }
    fn sign_in(&self, token: &str) {
        let user = User { id: "u".into(), email: "tv@example.invalid".into(), name: None };
        self.link.finish_sign_in(&AccountClient::new(&self.url), SignIn { token: token.into(), device_id: format!("id-{token}"), user }, &KEY).unwrap();
    }
    fn restart(&mut self) { self.link = Link::load(self.dir.join("jasktv-core-state.json"), &self.url, 7000, "full", vec![]); }
    fn put(&self, coll: &str, key: &str, value: serde_json::Value) { self.link.put_record(coll, key, value).unwrap(); }
    fn remove(&self, coll: &str, key: &str) { self.link.remove_and_share(coll, key, |_| {}).unwrap(); }
    fn has(&self, coll: &str, key: &str) -> Option<serde_json::Value> { self.link.synced(|s| Link::held(s, &(coll.into(), key.into()))) }
    fn waits(&self) -> Vec<(String, String)> { self.link.synced(|s| s.pending.keys().cloned().collect()) }
    /// As the run loop does every few minutes.
    fn round(&self) { if self.link.catch_up_now() { self.link.flush_pending(); } }
    /// What was written here was written `ago` ms ago.
    fn age(&self, ago: i64) { for w in self.link.synced.lock().unwrap().pending.values_mut() { w.at = now_ms() - ago; } }
}
impl Drop for Device { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

fn playlist(url: &str, user: &str, password: &str) -> serde_json::Value {
    json!({ "name": "P", "kind": "XTREAM", "url": url, "username": user, "password": password, "macAddress": null, "enabled": true })
}

/// 1. A list made here joins the account's: its entries first, then those it lacks, and the account gets the whole.
#[test]
fn lists_made_here_join_the_accounts() {
    let server = Server::new();
    let addon = |url: &str| json!({ "manifestUrl": url, "name": "A" });
    server.has("st", "stremioAddons", Some(json!([addon("https://one.example/manifest.json"), addon("https://two.example/key/manifest.json")])), HOUR);
    server.has("st", "followedTeams", Some(json!("[\"nba:1\"]")), HOUR);
    server.has("st", "tmdbKey", Some(json!("theirs")), HOUR);
    let d = Device::new("lists", &server);
    d.put("st", "stremioAddons", json!([addon("stremio://two.example/key/manifest.json"), addon("https://three.example/manifest.json")]));
    d.put("st", "followedTeams", json!(["nba:2", "nba:1"]));
    d.put("st", "liveRegions", json!(["AU"]));
    d.put("st", "tmdbKey", json!("mine"));
    d.sign_in("a");
    let addons = json!([addon("https://one.example/manifest.json"), addon("https://two.example/key/manifest.json"), addon("https://three.example/manifest.json")]);
    for (key, want) in [("stremioAddons", addons), ("followedTeams", json!("[\"nba:1\",\"nba:2\"]")), ("liveRegions", json!(["AU"])), ("tmdbKey", json!("theirs"))] {
        assert_eq!((server.get("st", key), d.has("st", key)), (Some(want.clone()), Some(want)), "{key}");
    }
    assert!(d.waits().is_empty());
}

/// 1. Joined but not sent (the plan has ended): both are in it here, and signing out leaves what was made here, only that.
#[test]
fn a_list_that_was_never_sent_goes_back_to_what_it_was() {
    let server = Server::new();
    server.has("st", "followedSports", Some(json!(["afl"])), HOUR);
    server.set(|a| a.ended = Some(402));
    let d = Device::new("list-back", &server);
    d.put("st", "followedSports", json!(["nba"]));
    let user = User { id: "u".into(), email: "tv@example.invalid".into(), name: None };
    let _ = d.link.finish_sign_in(&AccountClient::new(&d.url), SignIn { token: "a".into(), device_id: "id-a".into(), user }, &KEY);
    d.round();
    assert_eq!(d.has("st", "followedSports"), Some(json!(["afl", "nba"])));
    d.link.logout().unwrap();
    assert_eq!(d.has("st", "followedSports"), Some(json!(["nba"])));
}

/// 2. What was taken off Keep watching signed out goes to the account, unless it says so of a later time.
#[test]
fn keep_watching_removals_made_signed_out_reach_the_account() {
    let server = Server::new();
    server.has("cw", "main|movie|tmdb|2", Some(json!({ "t": 100 })), HOUR);
    server.has("cw", "main|movie|tmdb|3", Some(json!({ "t": 900 })), HOUR);
    let d = Device::new("cutoffs", &server);
    for n in [1, 2, 3] { d.put("cw", &format!("main|movie|tmdb|{n}"), json!({ "t": 500 })); }
    d.sign_in("a");
    for (n, t) in [(1, 500), (2, 500), (3, 900)] {
        let key = format!("main|movie|tmdb|{n}");
        assert_eq!((server.get("cw", &key), d.has("cw", &key)), (Some(json!({ "t": t })), Some(json!({ "t": t }))), "{key}");
    }
    assert!(d.waits().is_empty());
}

/// 3. What was removed from the account long ago doesn't take what was set here since. What was removed later does.
#[test]
fn an_old_removal_does_not_take_what_was_set_here_since() {
    let server = Server::new();
    let what = [("st", "tmdbKey", json!("mine")), ("pl", "p1", playlist("http://a.example", "u", "p")), ("fv", "movie|tmdb|1", json!(true)),
        ("srcpref", "movie|1", json!("own:x")), ("cm", "p1|5", json!({ "f": true })), ("tv", "main|bbc", json!({ "s": "p1", "id": "5", "i": 0 })), ("pr", "sam", json!({ "name": "Sam" }))];
    for (ago, stays) in [(2 * HOUR, true), (HOUR / 2, false)] {
        for (coll, key, _) in &what { server.has(coll, key, None, ago); }
        let d = Device::new(if stays { "removed-before" } else { "removed-since" }, &server);
        for (coll, key, v) in &what { d.put(coll, key, v.clone()); }
        d.age(HOUR);
        // Seen before anything could be sent, too.
        server.set(|a| a.ended = Some(402));
        let user = User { id: "u".into(), email: "tv@example.invalid".into(), name: None };
        let _ = d.link.finish_sign_in(&AccountClient::new(&d.url), SignIn { token: "a".into(), device_id: "id-a".into(), user }, &KEY);
        for (coll, key, v) in &what { assert_eq!(d.has(coll, key), stays.then(|| v.clone()), "{coll} {key} here"); }
        server.set(|a| a.ended = None);
        d.round();
        for (coll, key, v) in &what { assert_eq!((server.get(coll, key), d.has(coll, key)), (stays.then(|| v.clone()), stays.then(|| v.clone())), "{coll} {key}"); }
        assert!(d.waits().is_empty());
    }
}

/// 4. Signed in without the internet, or with a plan that has ended: it counts here at once, over a restart, and is sent
/// when it can be. A newer change made elsewhere stands.
#[test]
fn changes_made_offline_are_kept_and_sent_later() {
    let server = Server::new();
    let mut d = Device::new("offline", &server);
    server.has("st", "omdbKey", Some(json!("old")), HOUR);
    server.has("st", "liveRegions", Some(json!(["UK"])), HOUR);
    server.has("fv", "movie|tmdb|9", Some(json!(true)), HOUR);
    d.sign_in("a");
    for (n, off) in [(1, None), (2, Some(402)), (3, Some(503))] {
        server.set(|a| match off { None => a.down = true, s => a.ended = s });
        let list = format!("p{n}");
        d.put("pl", &list, playlist(&format!("http://{n}.example"), "u", "p"));
        d.put("st", "tmdbKey", json!(n));
        d.put("st", "liveRegions", json!(["AU"]));
        d.put("fv", &format!("movie|tmdb|{n}"), json!(true));
        d.put("pr", &list, json!({ "name": list }));
        d.remove("fv", "movie|tmdb|9");
        d.restart();
        assert!(d.has("pl", &list).is_some() && d.has("fv", "movie|tmdb|9").is_none() && d.has("st", "tmdbKey") == Some(json!(n)));
        // Elsewhere, meanwhile: one after what was done here, one before it.
        d.age(HOUR / 2);
        server.has("st", "liveRegions", Some(json!(["NZ"])), HOUR / 4);
        server.has("st", "omdbKey", Some(json!("new")), HOUR / 4);
        server.set(|a| (a.down, a.ended) = (false, None));
        d.round();
        assert!(d.waits().is_empty(), "{:?}", d.waits());
        for (coll, key, want) in [("st", "tmdbKey", Some(json!(n))), ("st", "omdbKey", Some(json!("new"))), ("st", "liveRegions", Some(json!(["NZ"]))),
            ("fv", &format!("movie|tmdb|{n}"), Some(json!(true))), ("fv", "movie|tmdb|9", None), ("pr", &list, Some(json!({ "name": list })))] {
            assert_eq!((server.get(coll, key), d.has(coll, key)), (want.clone(), want), "{coll} {key}, {n}");
        }
        assert!(server.get("pl", &list).is_some());
        server.has("fv", "movie|tmdb|9", Some(json!(true)), 0);
        d.round();
    }
    // Refused for what it is: said, and not kept.
    server.set(|a| a.refuses.push(("st", "tmdbKey")));
    assert_eq!(d.link.put_record("st", "tmdbKey", json!("bad")), Err("Bad record data".to_string()));
    assert_eq!((d.has("st", "tmdbKey"), d.waits().len()), (Some(json!(3)), 0));
}

/// 5. One the account refuses stays here, isn't asked about again and again, and holds up none of the others.
#[test]
fn a_refused_record_does_not_stop_the_rest() {
    let server = Server::new();
    server.set(|a| a.refuses = vec![("cm", "p1|1"), ("wp", "main|movie|p1|1")]);
    let d = Device::new("refused", &server);
    d.put("cm", "p1|1", json!({ "f": true }));
    d.put("fv", "movie|tmdb|1", json!(true));
    d.put("st", "tmdbKey", json!("mine"));
    for id in [1, 2] {
        let (key, v) = (format!("main|movie|p1|{id}"), json!({ "p": 5, "d": 9, "t": 7 }));
        d.link.remember_position(&key, v.clone());
        d.put("wp", &key, v);
    }
    d.sign_in("a");
    assert!(server.get("fv", "movie|tmdb|1").is_some() && server.get("st", "tmdbKey").is_some() && server.get("wp", "main|movie|p1|2").is_some());
    assert!(d.has("cm", "p1|1").is_some() && d.has("wp", "main|movie|p1|1").is_some(), "still here");
    let asked = server.at.lock().unwrap().asked;
    d.round();
    d.round();
    assert_eq!(server.at.lock().unwrap().asked, asked, "not asked again");
    d.link.logout().unwrap();
    assert!(d.has("cm", "p1|1").is_some(), "made here, it stays here");
}

/// 6. Reminders, and all else changed on an account it didn't hear of, don't go to the next one. Those set without one do.
#[test]
fn what_an_account_was_never_sent_does_not_go_to_the_next() {
    let (first, second) = (Server::new(), Server::new());
    let mut d = Device::new("next-account", &first);
    d.link.keep("rm", "main|r|before", Some(json!({ "title": "Before", "at": 1, "keys": [] })));
    d.sign_in("a");
    assert!(first.get("rm", "main|r|before").is_some());
    first.set(|a| a.down = true);
    d.link.keep("rm", "main|r|theirs", Some(json!({ "title": "Theirs", "at": 1, "keys": [] })));
    d.put("st", "tmdbKey", json!("theirs"));
    d.link.logout().unwrap();
    assert!(d.waits().is_empty() && d.has("rm", "main|r|theirs").is_none() && d.has("st", "tmdbKey").is_none());
    d.link.keep("rm", "main|r|own", Some(json!({ "title": "Own", "at": 1, "keys": [] })));
    d.url = second.url.clone();
    d.restart();
    d.sign_in("b");
    assert!(second.get("rm", "main|r|own").is_some(), "set without an account");
    assert!(second.get("rm", "main|r|theirs").is_none() && second.get("st", "tmdbKey").is_none());
}

/// 7. The same login by http and https is one playlist, and all that named the one from here names the account's.
#[test]
fn the_same_provider_twice_is_one_playlist() {
    let server = Server::new();
    server.has("pl", "theirs", Some(playlist("https://TV.example:8080/", "u", "old")), HOUR);
    server.has("pl", "other", Some(playlist("https://tv.example:9090", "u", "p")), HOUR);
    server.has("wp", "main|movie|theirs|2", Some(json!({ "p": 90, "t": 900 })), HOUR);
    let d = Device::new("same-provider", &server);
    d.put("pl", "mine", playlist("http://tv.example:8080", "u", "new"));
    d.put("pl", "another", playlist("http://tv.example:8080", "someone", "p"));
    for (id, t) in [(1, 500), (2, 500)] { d.put("wp", &format!("main|movie|mine|{id}"), json!({ "p": 5, "t": t })); }
    d.put("srcpref", "movie|1", json!("movie|mine|1"));
    d.put("srcpref", "show|2", json!("ep|mine|77/3"));
    d.put("fv", "movie|mine|1", json!(true));
    d.put("fv", "p:sam|movie|mine|1", json!(true));
    d.put("cm", "mine|5", json!({ "f": true }));
    d.put("tv", "main|mine|5", json!({ "s": "mine", "id": "5", "i": 0 }));
    d.link.keep("rm", "main|r|mine|5|1000", Some(json!({ "title": "News", "at": 1000, "keys": ["mine|5", "x|1"] })));
    d.sign_in("a");
    for (coll, key, want) in [("pl", "theirs", playlist("https://TV.example:8080/", "u", "new")), ("pl", "other", playlist("https://tv.example:9090", "u", "p")),
        ("pl", "another", playlist("http://tv.example:8080", "someone", "p")),
        ("wp", "main|movie|theirs|1", json!({ "p": 5, "t": 500 })), ("wp", "main|movie|theirs|2", json!({ "p": 90, "t": 900 })),
        ("srcpref", "movie|1", json!("movie|theirs|1")), ("srcpref", "show|2", json!("ep|theirs|77/3")),
        ("fv", "movie|theirs|1", json!(true)), ("fv", "p:sam|movie|theirs|1", json!(true)), ("cm", "theirs|5", json!({ "f": true })),
        ("tv", "main|theirs|5", json!({ "s": "theirs", "id": "5", "i": 0 })),
        ("rm", "main|r|theirs|5|1000", json!({ "title": "News", "at": 1000, "keys": ["theirs|5", "x|1"] }))] {
        assert_eq!((server.get(coll, key), d.has(coll, key)), (Some(want.clone()), Some(want)), "{coll} {key}");
    }
    assert!(d.has("pl", "mine").is_none() && server.get("pl", "mine").is_none() && d.waits().is_empty());
    // The account's password is the later one: it stays.
    let d = Device::new("older-password", &server);
    d.put("pl", "mine", playlist("http://tv.example:9090", "u", "older"));
    d.age(2 * HOUR);
    d.sign_in("b");
    assert_eq!((server.get("pl", "other").unwrap()["password"].clone(), d.has("pl", "mine")), (json!("p"), None));
}

/// 7. One user of one Jellyfin server is one connection, and where its films were left goes with it.
#[test]
fn the_same_jellyfin_user_twice_is_one_connection() {
    let server = Server::new();
    let of = |base: &str, user: &str, token: &str| json!({ "base": base, "token": token, "user": user, "name": "Me" });
    server.has("st", "jellyfinConnection:aa", Some(of("https://jf.example", "u1", "old")), HOUR);
    let d = Device::new("jellyfin", &server);
    d.put("st", "jellyfinConnection:bb", of("http://jf.example", "u1", "new"));
    d.put("st", "jellyfinConnection:cc", of("http://jf.example", "u2", "t"));
    d.put("wp", "main|own:jf-bb-0123", json!({ "p": 5, "t": 500 }));
    d.put("srcpref", "movie|1", json!("own:jf-bb-0123"));
    d.sign_in("a");
    for (coll, key, want) in [("st", "jellyfinConnection:aa", of("https://jf.example", "u1", "new")), ("st", "jellyfinConnection:cc", of("http://jf.example", "u2", "t")),
        ("wp", "main|own:jf-aa-0123", json!({ "p": 5, "t": 500 })), ("srcpref", "movie|1", json!("own:jf-aa-0123"))] {
        assert_eq!((server.get(coll, key), d.has(coll, key)), (Some(want.clone()), Some(want)), "{coll} {key}");
    }
    assert!(d.has("st", "jellyfinConnection:bb").is_none() && server.get("st", "jellyfinConnection:bb").is_none());
}

/// 8. Who paired with this device's own code still gets in after a sign-out. Whoever knew its secret from the account doesn't,
/// and neither does after the account threw the device out.
#[test]
fn paired_devices_stay_paired_at_sign_out() {
    let server = Server::new();
    let d = Device::new("paired", &server);
    let (code, _) = d.link.pair_begin();
    let (token, _) = d.link.pair_exchange(&code, "Phone", "phone").unwrap();
    d.sign_in("a");
    let secret = d.link.access_secret();
    d.link.logout().unwrap();
    assert!(d.link.token_ok(&token) && !d.link.token_ok(&secret) && d.link.paired_clients().len() == 1);
    d.sign_in("b");
    d.link.clear_saved_account(true);
    assert!(!d.link.token_ok(&token));
}

/// 9. Signed out keeping things: all of it is here, over a restart, the account's own isn't, and another account gets what
/// it lacks. Without that nothing of the account's stays.
#[test]
fn signing_out_can_keep_this_devices_things() {
    let (first, second) = (Server::new(), Server::new());
    let what = [("pl", "p1", playlist("http://a.example", "u", "p")), ("st", "tmdbKey", json!("k")), ("st", "stremioAddons", json!([{ "manifestUrl": "https://one.example/manifest.json", "name": "A" }])),
        ("st", "jellyfinConnection:aa", json!({ "base": "http://jf", "token": "t", "user": "u", "name": "n" })), ("wp", "main|movie|p1|1", json!({ "p": 5, "d": 9, "t": 500 })),
        ("fv", "movie|tmdb|1", json!(true)), ("cw", "main|movie|tmdb|2", json!({ "t": 5 })), ("cm", "p1|5", json!({ "f": true })), ("tv", "main|bbc", json!({ "s": "p1", "id": "5", "i": 0 })),
        ("pr", "sam", json!({ "name": "Sam" })), ("rm", "main|t|nba:13", json!({ "at": 1 })), ("srcpref", "movie|1", json!("movie|p1|1"))];
    for (coll, key, v) in &what { first.has(coll, key, Some(v.clone()), HOUR); }
    first.has("core", "pc", Some(json!({ "secret": "theirs", "addresses": ["192.0.2.9"] })), HOUR);
    let mut d = Device::new("keep", &first);
    d.sign_in("a");
    d.link.logout().unwrap();
    for (coll, key, _) in &what { assert_eq!(d.has(coll, key), None, "{coll} {key} went with the account"); }
    // Without the internet too, and with something the account never heard of.
    d.sign_in("a2");
    first.set(|a| a.down = true);
    d.put("fv", "movie|tmdb|7", json!(true));
    d.link.logout_keeping(true).unwrap();
    d.restart();
    assert!(!d.link.has_account() && d.link.identity().is_none() && d.link.servers().is_empty() && d.link.shared("core", "pc").is_none());
    for (coll, key, v) in &what { assert_eq!(d.has(coll, key), Some(v.clone()), "{coll} {key} stayed"); }
    assert!(d.has("fv", "movie|tmdb|7").is_some());
    // The same account again: it has all of it, and is sent only what it hasn't. What was removed there since stays so.
    first.set(|a| (a.down, a.asked) = (false, 0));
    first.has("fv", "movie|tmdb|1", None, 0);
    d.sign_in("a3");
    assert_eq!(first.at.lock().unwrap().asked, 4, "core's own record, its last one's removal, the reminder and the one title");
    assert!(first.get("fv", "movie|tmdb|7").is_some() && first.get("fv", "movie|tmdb|1").is_none() && d.waits().is_empty());
    first.has("fv", "movie|tmdb|1", Some(json!(true)), -1);
    d.round();
    d.link.logout_keeping(true).unwrap();
    second.has("st", "tmdbKey", Some(json!("second")), HOUR);
    d.url = second.url.clone();
    d.restart();
    d.sign_in("b");
    for (coll, key, v) in &what {
        let want = if *key == "tmdbKey" { json!("second") } else { v.clone() };
        assert_eq!((second.get(coll, key), d.has(coll, key)), (Some(want.clone()), Some(want)), "{coll} {key} in the second");
    }
    assert!(d.waits().is_empty());
}

/// 10. Thrown out from elsewhere: the run loop clears the device as before, and it can say why until the next sign-in.
#[test]
fn a_device_signed_out_from_elsewhere_says_so() {
    let server = Server::new();
    let mut d = Device::new("elsewhere", &server);
    d.sign_in("a");
    d.link.logout().unwrap();
    assert_eq!(d.link.signed_out_elsewhere(), None, "signed out here");
    d.sign_in("b");
    server.set(|a| a.unknown.push("b".into()));
    let link = d.link.clone();
    link.set_in_app("launch".into());
    std::thread::spawn(move || link.run());
    let started = Instant::now();
    while d.link.has_account() && started.elapsed() < Duration::from_secs(20) { std::thread::sleep(Duration::from_millis(20)); }
    std::thread::sleep(Duration::from_millis(100));
    assert!(d.link.signed_out_elsewhere().is_some_and(|t| now_ms() - t < 60_000));
    d.restart();
    assert!(d.link.signed_out_elsewhere().is_some() && !d.link.has_account());
    d.sign_in("c");
    assert_eq!(d.link.signed_out_elsewhere(), None);
}

/// 11. Signed out without the internet: the server is told once it can be, with what it was never sent, and then no more.
#[test]
fn an_offline_sign_out_is_told_later() {
    let server = Server::new();
    let mut d = Device::new("told-later", &server);
    let state = |d: &Device| std::fs::read_to_string(d.dir.join("jasktv-core-state.json")).unwrap();
    d.sign_in("a");
    assert!(server.get("core", "id-a").is_some());
    server.set(|a| a.down = true);
    d.put("fv", "movie|tmdb|1", json!(true));
    d.link.logout().unwrap();
    assert!(state(&d).contains("\"a\"") && !state(&d).contains(&crypto::key_to_text(&KEY)), "the token waits, the account's key is gone");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(d.dir.join("jasktv-core-state.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let again = |d: &Device| { *d.link.left_tried.lock().unwrap() = None; d.link.tell_left(); d.link.saved.lock().unwrap().left.len() };
    assert_eq!(again(&d), 1, "still away");
    d.restart();
    server.set(|a| a.down = false);
    assert_eq!(again(&d), 0);
    assert_eq!(server.at.lock().unwrap().left, ["a"]);
    assert!(server.get("core", "id-a").is_none() && server.get("fv", "movie|tmdb|1").is_some());
    assert!(!state(&d).contains("\"a\""));
    // One the server says no to isn't asked about again.
    d.sign_in("b");
    server.set(|a| a.down = true);
    d.link.logout().unwrap();
    server.set(|a| { a.down = false; a.unknown.push("b".into()); });
    assert_eq!(again(&d), 0);
}
