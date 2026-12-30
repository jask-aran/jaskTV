//! Against a pretend OpenSubtitles on this machine. Nothing here asks the real one anything.
use super::*;

#[derive(Default)]
struct Pretend {
    /// Method, path with its question, whether the key came, and the token.
    asked: Vec<(String, String, bool, Option<String>)>,
    /// How many more downloads it gives an address, and a login.
    free: i64,
    signed: i64,
    token: String,
    file: Vec<u8>,
    says: Option<u16>,
}

fn pretend(set: impl FnOnce(&mut Pretend)) -> (String, Arc<Mutex<Pretend>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let mut p = Pretend { free: 5, signed: 20, token: "t1".into(), file: b"1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\n".to_vec(), ..Default::default() };
    set(&mut p);
    let state = Arc::new(Mutex::new(p));
    let (all, at) = (state.clone(), base.clone());
    std::thread::spawn(move || {
        for mut r in server.incoming_requests() {
            let mut body = String::new();
            let _ = r.as_reader().read_to_string(&mut body);
            let body: Value = serde_json::from_str(&body).unwrap_or_default();
            let mut s = all.lock().unwrap();
            let header = |k: &str| r.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(k)).map(|h| h.value.as_str().to_string());
            let token = header("Authorization").and_then(|t| t.strip_prefix("Bearer ").map(String::from));
            let url = r.url().to_string();
            s.asked.push((r.method().to_string(), url.clone(), header("Api-Key").as_deref() == Some("app"), token.clone()));
            let path = url.split('?').next().unwrap();
            let (code, answer) = match path {
                _ if s.says.is_some() => (s.says.unwrap(), json!({ "message": "You cannot consume this service" }).to_string().into_bytes()),
                "/login" if body["password"] == "right" => (200, json!({ "token": s.token, "base_url": "evil.example", "user": { "allowed_downloads": 20 } }).to_string().into_bytes()),
                "/login" => (401, json!({ "message": "Error, invalid username/password", "status": 401 }).to_string().into_bytes()),
                "/logout" => (200, b"{}".to_vec()),
                "/subtitles" => (200, found(url.contains("moviehash=")).to_string().into_bytes()),
                "/download" if token.is_some() && token.as_deref() != Some(&s.token) => (500, br#"{"message":"invalid token"}"#.to_vec()),
                "/download" => {
                    let left = if token.is_some() { &mut s.signed } else { &mut s.free };
                    *left -= 1;
                    let left = *left;
                    if left < 0 {
                        (406, json!({ "requests": 6, "remaining": -1, "message": "You have downloaded your allowed 5 subtitles for 24h.", "reset_time": "23 hours and 57 minutes" }).to_string().into_bytes())
                    } else {
                        (200, json!({ "link": format!("{at}/file/{}", body["file_id"]), "remaining": left, "reset_time": "7 hours" }).to_string().into_bytes())
                    }
                }
                _ => (200, s.file.clone()),
            };
            drop(s);
            let _ = r.respond(tiny_http::Response::from_data(answer).with_status_code(code));
        }
    });
    (base, state)
}

fn found(hashed: bool) -> Value {
    let one = |id: i64, more: Value| {
        let mut a = json!({ "language": "en", "release": format!("Release {id}"), "download_count": id, "nb_cd": 1, "files": [{ "file_id": id, "file_name": "x.srt" }] });
        for (k, v) in more.as_object().unwrap() { a[k] = v.clone(); }
        json!({ "id": id.to_string(), "type": "subtitle", "attributes": a })
    };
    json!({ "total_count": 7, "data": [
        one(1, json!({ "machine_translated": true })), one(2, json!({ "ai_translated": true })), one(3, json!({ "hearing_impaired": true })), one(4, json!({})), one(5, json!({ "download_count": 1 })),
        one(6, json!({ "moviehash_match": hashed, "download_count": 0 })), one(7, json!({ "nb_cd": 2, "files": [{ "file_id": 7 }, { "file_id": 8 }] })),
    ] })
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jasktv-subtitles-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}
fn on() -> Account { Account { on: true, languages: vec!["en".into()], ..Default::default() } }
fn sam(password: &str) -> Account { Account { username: "sam".into(), password: password.into(), ..on() } }
fn film() -> Title { Title { tmdb: Some(603), name: "The Matrix".into(), ..Default::default() } }
fn meta(file: i64) -> Meta { Meta { file, language: "en".into(), ..Default::default() } }
fn count(p: &Arc<Mutex<Pretend>>, path: &str) -> usize { p.lock().unwrap().asked.iter().filter(|a| a.1.starts_with(path)).count() }

#[test]
fn a_title_is_asked_for_as_they_want_it() {
    let (base, p) = pretend(|_| ());
    let s = Subtitles::with(&folder("ask"), &base, "app");
    let rows = s.find(&on(), &film(), Some("8e245d9679d31e12")).unwrap();
    let files: Vec<i64> = rows.iter().map(|r| r["file"].as_i64().unwrap()).collect();
    assert_eq!(files, [6, 4, 5, 3, 2, 1], "this very file's, plain, with the noises, then what no person translated; not one in two files");
    assert_eq!((&rows[0]["exact"], &rows[3]["hearing"], &rows[4]["made"], &rows[5]["made"], &rows[0]["here"]), (&json!(true), &json!(true), &json!("ai"), &json!("machine"), &json!(false)));
    let show = Title { tmdb: Some(1399), show: true, at: Some((1, 2)), name: String::new() };
    let _ = s.find(&Account { languages: vec!["fr".into(), "pt-br".into()], ..on() }, &show, None);
    let _ = s.find(&on(), &Title { name: "Amélie 2".into(), ..Default::default() }, None);
    let asked = p.lock().unwrap().asked.clone();
    let urls: Vec<&str> = asked.iter().map(|a| a.1.as_str()).collect();
    assert_eq!(urls, [
        "/subtitles?languages=en&machine_translated=include&moviehash=8e245d9679d31e12&tmdb_id=603&type=movie",
        "/subtitles?episode_number=2&languages=fr&machine_translated=include&parent_tmdb_id=1399&season_number=1&type=episode",
        "/subtitles?episode_number=2&languages=pt-br&machine_translated=include&parent_tmdb_id=1399&season_number=1&type=episode",
        "/subtitles?languages=en&machine_translated=include&query=am%C3%A9lie+2&type=movie",
    ]);
    assert!(asked.iter().all(|a| a.2 && a.3.is_none()));
    s.find(&on(), &film(), Some("8e245d9679d31e12")).unwrap();
    assert_eq!(p.lock().unwrap().asked.len(), 4, "the same again isn't asked again");
    assert!(s.find(&on(), &Title::default(), None).unwrap().is_empty(), "nothing to ask by, so nothing is asked");
}

#[test]
fn nothing_is_asked_while_it_is_off_or_has_no_key() {
    let (base, p) = pretend(|_| ());
    let off = Subtitles::with(&folder("off"), &base, "app");
    assert_eq!(off.find(&Account::of(None), &film(), None), Err(Fail::Off));
    assert_eq!(off.fetch(&Account::of(None), "k", meta(4)).unwrap_err(), Fail::Off);
    let bare = Subtitles::with(&folder("bare"), &base, "");
    assert_eq!(bare.find(&on(), &film(), None), Err(Fail::NoKey));
    assert_eq!(bare.fetch(&on(), "k", meta(4)).unwrap_err(), Fail::NoKey);
    assert_eq!((bare.status(&on())["available"].clone(), p.lock().unwrap().asked.len()), (json!(false), 0));
}

#[test]
fn a_second_play_costs_no_download() {
    let (base, p) = pretend(|_| ());
    let dir = folder("kept");
    let s = Subtitles::with(&dir, &base, "app");
    assert_eq!(s.fetch(&on(), "movie|a|1", meta(4)).unwrap(), [(1.0, 2.5, "0,0,Default,,0,0,0,,Hello".to_string())]);
    let file = p.lock().unwrap().asked.last().unwrap().clone();
    assert_eq!((file.1.as_str(), file.2), ("/file/4", false), "the key doesn't go to where the file is");
    // Another copy of it, and the next start, with it off by then.
    s.fetch(&on(), "add|x|movie:603|4.g.f", meta(4)).unwrap();
    let s = Subtitles::with(&dir, &base, "app");
    let kept = s.kept("movie|a|1");
    assert_eq!((&kept["track"]["meta"]["file"], &kept["track"]["cues"][0][2]), (&json!(4), &json!("0,0,Default,,0,0,0,,Hello")));
    s.fetch(&Account::default(), "movie|a|1", meta(4)).unwrap();
    assert_eq!(count(&p, "/download"), 1);
    // Off is remembered too, with what there is to turn on again.
    let none = s.choose("movie|a|1", None);
    assert_eq!((none["track"].is_null(), none["have"].as_array().unwrap().len()), (true, 1));
    assert_eq!(s.choose("movie|a|1", Some(4))["track"]["meta"]["file"], 4);
    assert!(s.choose("movie|a|1", Some(99))["track"].is_null(), "not one it hasn't got");
    assert!(s.choose("never", Some(4))["have"].as_array().unwrap().is_empty());
    assert_eq!(s.find(&on(), &film(), None).unwrap().iter().filter(|r| r["here"] == true).count(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_days_downloads_run_out() {
    let (base, p) = pretend(|p| { p.free = 1; p.signed = 1; });
    let s = Subtitles::with(&folder("limit"), &base, "app");
    s.fetch(&on(), "a", meta(1)).unwrap();
    assert_eq!(s.status(&on())["left"], 0);
    let out = s.fetch(&on(), "a", meta(2)).unwrap_err();
    assert_eq!((out.why(), out.words().as_str()), ("limit-sign-in", "Today’s free downloads are used up. There are more in 23 hours and 57 minutes. Sign in to OpenSubtitles for more now."));
    // Signed in, it's the person's own.
    s.fetch(&sam("right"), "a", meta(2)).unwrap();
    assert_eq!(s.fetch(&sam("right"), "a", meta(3)).unwrap_err().why(), "limit");
    assert_eq!(count(&p, "/login"), 1, "one sign-in for all of it");
    assert!(s.fetch(&sam("right"), "a", meta(1)).is_ok(), "what is here still is");
}

#[test]
fn a_wrong_login_is_tried_once() {
    let (base, p) = pretend(|_| ());
    let s = Subtitles::with(&folder("login"), &base, "app");
    for _ in 0..3 { assert_eq!(s.fetch(&sam("wrong"), "a", meta(1)).unwrap_err(), Fail::SignIn); }
    assert_eq!((count(&p, "/login"), count(&p, "/download")), (1, 0));
    assert_eq!(s.status(&sam("wrong"))["refused"], true);
    assert!(s.token(&sam("right")).unwrap().is_some_and(|t| t.1 == base), "and never at a host that isn't theirs");
    // Their token stopped counting: a new one, and on.
    p.lock().unwrap().token = "t2".into();
    s.fetch(&sam("right"), "a", meta(1)).unwrap();
    assert_eq!(count(&p, "/login"), 3);
    s.sign_out();
    assert_eq!(count(&p, "/logout"), 1);
    let said = s.status(&sam("right")).to_string();
    assert!(!said.contains("right") && !said.contains("app\"") && !said.contains("t2"), "neither password, key nor token is told: {said}");
}

#[test]
fn what_goes_wrong_is_said() {
    let nobody = Subtitles::with(&folder("away"), "http://127.0.0.1:1", "app");
    assert_eq!(nobody.find(&on(), &film(), None), Err(Fail::Offline));
    let (base, _) = pretend(|p| p.says = Some(403));
    assert_eq!(Subtitles::with(&folder("key"), &base, "app").find(&on(), &film(), None), Err(Fail::Key));
    let (base, p) = pretend(|p| p.says = Some(429));
    assert_eq!(Subtitles::with(&folder("busy"), &base, "app").find(&on(), &film(), None), Err(Fail::Busy));
    assert_eq!(p.lock().unwrap().asked.len(), 2, "once more, and no more");
    // A page instead of a file isn't kept.
    let (base, p) = pretend(|p| p.file = b"<html>gone</html>".to_vec());
    let s = Subtitles::with(&folder("page"), &base, "app");
    assert_eq!(s.fetch(&on(), "a", meta(1)).unwrap_err(), Fail::Broken);
    assert!(!s.path(1).exists());
    // One whose letters can't be made out is: it has been paid for.
    p.lock().unwrap().file = b"1\n00:00:01,000 --> 00:00:02,000\n\xa1\xa2\xa3\n".to_vec();
    let thai = || Meta { language: "th".into(), ..meta(2) };
    for _ in 0..2 { assert_eq!(s.fetch(&on(), "a", thai()).unwrap_err(), Fail::Letters); }
    assert_eq!(count(&p, "/download"), 2);
}

#[test]
fn a_setting_has_only_what_belongs_in_it() {
    let none = Account::of(None);
    assert_eq!((none.on, none.signed(), none.languages.clone()), (false, false, vec!["en".to_string()]));
    let v = json!({ "on": true, "username": "sam", "password": "right", "languages": ["PT-BR", "en", "en", "a/b", 4, "fr", "de", "es", "it"] });
    let a = Account::of(Some(&v));
    assert_eq!(a.languages, ["pt-br", "en", "fr", "de", "es"]);
    assert_eq!(Account::of(Some(&a.setting())), a);
}

#[test]
fn a_file_is_known_by_its_ends() {
    let dir = folder("hash");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.mkv");
    // 1 in every eighth byte's place: each 64-bit number is 1, and there are 8192 at either end.
    let bytes: Vec<u8> = (0..200_000).map(|i| u8::from(i % 8 == 0)).collect();
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(moviehash(&ends(&path).unwrap()).unwrap(), format!("{:016x}", 200_000 + 2 * 8192));
    std::fs::write(&path, &bytes[..70_000]).unwrap();
    assert_eq!(moviehash(&ends(&path).unwrap()), None, "they file none so small");
    std::fs::write(&path, b"x").unwrap();
    assert!(ends(&path).is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn srt_is_read_as_the_engines_read_it() {
    let text = "\u{feff}1\n00:00:01,500 --> 00:00:03,000 X1:10 X2:20\n<i>Who's there?</i>\n- <b>Me</b>\n\n2\n01:00:04.250 --> 01:00:05.000\n{\\an8}<font color=\"#FF8000\">Up here</font>\n\n3\n00:00:09,000 --> 00:00:08,000\nbackwards\n\n4\n00:00:10,000 --> 00:00:11,000\n1984\n\n5\n00:00:12,000 --> 00:00:13,000\n2 < 3 & <3\n";
    let c = read::cues(&read::decode(text.as_bytes(), "en").unwrap());
    let said: Vec<(f64, f64, &str)> = c.iter().map(|c| (c.0, c.1, c.2.splitn(9, ',').nth(8).unwrap())).collect();
    assert_eq!(said, [
        (1.5, 3.0, "{\\i1}Who's there?{\\i0}\\N- {\\b1}Me{\\b0}"),
        (10.0, 11.0, "1984"),
        (12.0, 13.0, "2 < 3 & <3"),
        (3604.25, 3605.0, "{\\an8}{\\c&H0080FF&}Up here{\\c}"),
    ]);
    assert!(read::cues("<html>").is_empty());
    let vtt = read::cues("WEBVTT\n\n00:01.000 --> 00:02.000 line:0\n<v Sam>Hi</v>\n");
    assert_eq!(vtt[0].2, "0,0,Default,,0,0,0,,Hi");
}

#[test]
fn letters_come_out_right() {
    assert_eq!(read::decode(b"caf\xe9 \x93x\x94", "fr").as_deref(), Some("café “x”"));
    assert_eq!(read::decode(b"\xcf\xf0\xe8\xe2\xe5\xf2, \xb8\xe6", "ru").as_deref(), Some("Привет, ёж"));
    assert_eq!(read::decode(b"\xc7\xd1", "ko"), None, "better said than shown as nonsense");
    assert_eq!(read::decode(&[0xFF, 0xFE, b'1', 0, b'\n', 0], "en").as_deref(), Some("1\n"));
    assert_eq!(read::decode(&[b'1', 0, b'\n', 0], "en").as_deref(), Some("1\n"));
    assert_eq!(read::decode("Zażółć".as_bytes(), "pl").as_deref(), Some("Zażółć"));
}

#[test]
fn a_subtitle_failure_carries_its_code_beside_its_english_words() {
    let answer = Fail::Offline.answer();
    assert_eq!((answer["error"].as_str(), answer["code"].as_str(), answer["why"].as_str()), (Some("Couldn’t reach OpenSubtitles. Check your connection and try again."), Some(crate::messages::SUBTITLES_OFFLINE), Some("offline")));
    let limited = Fail::Limit(String::new(), false).answer();
    assert_eq!((limited["code"].as_str(), limited["why"].as_str()), (Some(crate::messages::SUBTITLES_LIMIT_SIGN_IN), Some("limit-sign-in")));
}

#[test]
fn a_limit_with_a_reset_time_keeps_the_time_and_sends_no_code() {
    let (base, _) = pretend(|p| p.free = 0);
    let dir = folder("limit-time");
    let s = Subtitles::with(&dir, &base, "app");
    let out = s.fetch(&on(), "a", meta(1)).unwrap_err();
    let answer = out.answer();
    assert_eq!(answer.get("code").and_then(Value::as_str), None, "a code without the time would lose it");
    assert_eq!(answer["why"].as_str(), Some("limit-sign-in"));
    assert_eq!(answer["error"].as_str(), Some("Today’s free downloads are used up. There are more in 23 hours and 57 minutes. Sign in to OpenSubtitles for more now."));
    let _ = std::fs::remove_dir_all(dir);
}
