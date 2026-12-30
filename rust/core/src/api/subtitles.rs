//! Subtitles from OpenSubtitles.com, for a film or an episode whose own aren't there or aren't good.
//!
//!  - GET  /api/subtitles: whether it's on, who is signed in, the languages looked for.
//!  - GET  /api/subtitles/kept?k=: what this device has for a copy, and the ones that were on.
//!  - GET  /api/subtitles/find?k=&tmdb=&show=1&s=&e=&title=: what there is. Free, and as often as wanted.
//!  - POST /api/subtitles/get {"k", "file", "language", "name", ...}: one of them, which counts towards the day's downloads
//!    unless it is here already.
//!  - POST /api/subtitles/choose {"k", "file"}: which of those here is on for a copy; null for none.
//!  - POST /api/subtitles/set {"on", "languages", "prefer"}, /sign-in {"username", "password"}, /sign-out {}.
//!
//! Their rules (opensubtitles.stoplight.io, "Terms of use for integrators", 13 October 2026) are why it is as it is:
//! one key for the app and none asked of a person; 5 downloads a day for an address, then the person's own login; a fetched
//! file may be kept by whoever asked for it, without a time limit; nothing is fetched that nobody asked for; the credit
//! stands where subtitles are looked for. The key comes from the build (`JASKTV_OPENSUBTITLES_KEY`, from
//! .local/opensubtitles-key) and is never in the source. A build without one has none of this.
//!
//! Nothing here opens a stream of a playlist or an add-on: a file is only looked at to see which subtitles were made for
//! it when it is on this device or its home server.
//!
//! The setting "openSubtitles" ({on, languages, prefer, username, password}) is the account's, like a playlist's login.

use super::*;
use crate::messages;
use std::collections::BTreeMap;
use std::io::Read;

mod read;

const SETTING: &str = "openSubtitles";
const HOST: &str = "https://api.opensubtitles.com/api/v1";
const HOSTS: [&str; 2] = ["api.opensubtitles.com", "vip-api.opensubtitles.com"];
const KEY: Option<&str> = option_env!("JASKTV_OPENSUBTITLES_KEY");
const AGENT: &str = concat!("jaskTV v", env!("CARGO_PKG_VERSION"));
/// A login's token counts for 24 hours.
const TOKEN: Duration = Duration::from_secs(23 * 3600);
/// How long what was found is used again. They look for new ones once a day.
const FOUND: Duration = Duration::from_secs(1800);
/// How many languages are looked for, each with a question of its own: together one language would crowd out the others.
const LANGUAGES: usize = 5;
const SHOWN: usize = 25;
/// How many copies' choices are remembered, and how large a file of subtitles may be.
const COPIES: usize = 500;
const LARGEST: u64 = 4 << 20;
/// The ends of a file its hash is made of.
const END: u64 = 65_536;

/// Why something couldn't be done.
#[derive(Clone, Debug, PartialEq)]
enum Fail {
    Off,
    NoKey,
    Offline,
    Busy,
    /// The day's downloads are used up: when there are more, and whether someone is signed in.
    Limit(String, bool),
    SignIn,
    /// The app's own key isn't taken.
    Key,
    Gone,
    Letters,
    Broken,
}

impl Fail {
    fn why(&self) -> &'static str {
        match self {
            Fail::Off => "off",
            Fail::NoKey => "no-key",
            Fail::Offline => "offline",
            Fail::Busy => "busy",
            Fail::Limit(_, true) => "limit",
            Fail::Limit(_, false) => "limit-sign-in",
            Fail::SignIn => "sign-in",
            Fail::Key => "key",
            Fail::Gone => "gone",
            Fail::Letters => "letters",
            Fail::Broken => "broken",
        }
    }
    fn words(&self) -> String {
        match self {
            Fail::Off => "OpenSubtitles is off.".into(),
            Fail::NoKey => "This build of zedTV can’t use OpenSubtitles.".into(),
            Fail::Offline => "Couldn’t reach OpenSubtitles. Check your connection and try again.".into(),
            Fail::Busy => "OpenSubtitles is busy. Try again in a minute.".into(),
            Fail::Limit(when, signed) => {
                let more = if when.is_empty() { String::new() } else { format!(" There are more in {when}.") };
                if *signed { format!("Today’s downloads are used up.{more}") } else { format!("Today’s free downloads are used up.{more} Sign in to OpenSubtitles for more now.") }
            }
            Fail::SignIn => "OpenSubtitles doesn’t take that username and password.".into(),
            Fail::Key => "OpenSubtitles doesn’t let this version of zedTV in.".into(),
            Fail::Gone => "OpenSubtitles no longer has those. Pick others.".into(),
            Fail::Letters => "The letters in those can’t be read. Pick others.".into(),
            Fail::Broken => "There’s nothing to show in those. Pick others.".into(),
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Fail::Off => messages::SUBTITLES_OFF,
            Fail::NoKey => messages::SUBTITLES_NO_KEY,
            Fail::Offline => messages::SUBTITLES_OFFLINE,
            Fail::Busy => messages::SUBTITLES_BUSY,
            Fail::Limit(_, true) => messages::SUBTITLES_LIMIT,
            Fail::Limit(_, false) => messages::SUBTITLES_LIMIT_SIGN_IN,
            Fail::SignIn => messages::SUBTITLES_SIGN_IN,
            Fail::Key => messages::SUBTITLES_KEY,
            Fail::Gone => messages::SUBTITLES_GONE,
            Fail::Letters => messages::SUBTITLES_LETTERS,
            Fail::Broken => messages::SUBTITLES_BROKEN,
        }
    }
    fn answer(&self) -> Value {
        // A limit with a time has more words than its short code can carry, so leave the code off and keep the time.
        let mut answer = match self {
            Fail::Limit(when, _) if !when.trim().is_empty() => json!({ "error": self.words() }),
            _ => messages::value(self.code(), self.words()),
        };
        answer["why"] = json!(self.why());
        answer
    }
}

/// The account's setting.
#[derive(Clone, Debug, Default, PartialEq)]
struct Account {
    on: bool,
    username: String,
    password: String,
    languages: Vec<String>,
    /// The person's own language code, looked for before `languages`; empty when none.
    prefer: String,
}

impl Account {
    fn of(setting: Option<&Value>) -> Account {
        let v = setting.unwrap_or(&Value::Null);
        let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let mut languages = languages(&v["languages"]);
        if languages.is_empty() { languages.push("en".into()); }
        let prefer = language_code(&v["prefer"]).unwrap_or_default();
        Account { on: v["on"] == true, username: text("username"), password: text("password"), languages, prefer }
    }
    fn setting(&self) -> Value {
        json!({ "on": self.on, "username": self.username, "password": self.password, "languages": self.languages, "prefer": self.prefer })
    }
    /// What is searched, in order: the person's own language first, then the saved list, without repeats, five at most.
    fn search_languages(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.prefer.is_empty() { out.push(self.prefer.clone()); }
        for l in &self.languages { if !out.contains(l) { out.push(l.clone()); } }
        out.truncate(LANGUAGES);
        out
    }
    fn signed(&self) -> bool {
        !self.username.is_empty() && !self.password.is_empty()
    }
    /// Changes what `v` names, leaving fields it doesn't name as they are.
    fn apply(&mut self, v: &Value) {
        if let Some(on) = v["on"].as_bool() { self.on = on; }
        let asked = languages(&v["languages"]);
        if !asked.is_empty() { self.languages = asked; }
        if let Some(prefer) = v.get("prefer") { self.prefer = language_code(prefer).unwrap_or_default(); }
    }
    /// Which login it is, without saying it.
    fn mark(&self) -> String {
        addons::short(&format!("{}\n{}", self.username, self.password))
    }
}

/// One of their codes as stored: lower case, two to five letters and hyphens ("en", "pt-br").
fn language_code(v: &Value) -> Option<String> {
    let l = v.as_str()?.to_ascii_lowercase();
    ((2..=5).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')).then_some(l)
}

/// Their codes: "en", "pt-br".
fn languages(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in v.as_array().into_iter().flatten().filter_map(language_code) {
        if !out.contains(&l) { out.push(l); }
    }
    out.truncate(LANGUAGES);
    out
}

struct Session {
    mark: String,
    token: String,
    base: String,
    at: Instant,
}

/// What is being watched.
#[derive(Clone, Debug, Default, PartialEq)]
struct Title {
    tmdb: Option<i64>,
    show: bool,
    at: Option<(i64, i64)>,
    /// For one TMDB doesn't know: the film's name, or the show's.
    name: String,
}

impl Title {
    /// How one is asked for, but for the language. None: there's nothing to ask by.
    fn asked(&self) -> Option<BTreeMap<&'static str, String>> {
        let mut q = BTreeMap::new();
        match (self.tmdb.filter(|id| *id > 0 && *id < MADE_UP), self.show) {
            (Some(id), true) => { q.insert("parent_tmdb_id", id.to_string()); }
            (Some(id), false) => { q.insert("tmdb_id", id.to_string()); }
            (None, _) if self.name.trim().is_empty() => return None,
            (None, _) => { q.insert("query", self.name.trim().to_lowercase()); }
        }
        if self.show {
            let (s, e) = self.at?;
            q.insert("season_number", s.to_string());
            q.insert("episode_number", e.to_string());
        }
        q.insert("type", if self.show { "episode" } else { "movie" }.into());
        // They leave those out unless asked. They come last, and say what they are.
        q.insert("machine_translated", "include".into());
        Some(q)
    }
}

/// One that is kept, and what the list says of it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, Deserialize)]
#[serde(default)]
struct Meta {
    file: i64,
    language: String,
    name: String,
    exact: bool,
    hearing: bool,
    forced: bool,
    /// Who translated it, when no person did: "ai" or "machine".
    made: String,
}

/// What one copy of a title has.
#[derive(Clone, Debug, Default, serde::Serialize, Deserialize)]
#[serde(default)]
struct Held {
    k: String,
    chosen: Option<i64>,
    have: Vec<Meta>,
}

pub(super) struct Subtitles {
    key: String,
    base: String,
    dir: PathBuf,
    /// Newest last. None until it's been read.
    kept: Mutex<Option<Vec<Held>>>,
    session: Mutex<Option<Session>>,
    /// The login that was refused: it isn't tried again until it changes, as they ask.
    refused: Mutex<Option<String>>,
    found: Mutex<Vec<(String, Instant, Arc<Vec<Value>>)>>,
    /// One is fetched at a time, so a second press doesn't cost a second download.
    fetching: Mutex<()>,
    hashes: Mutex<HashMap<String, Option<String>>>,
    /// How many downloads are left today, and whose that is.
    left: Mutex<Option<(String, i64)>>,
}

impl Subtitles {
    pub(super) fn at(dir: &Path) -> Subtitles {
        Subtitles::with(dir, HOST, KEY.unwrap_or("").trim())
    }

    fn with(dir: &Path, base: &str, key: &str) -> Subtitles {
        Subtitles {
            key: key.into(), base: base.into(), dir: dir.join("subtitles"), kept: Mutex::new(None), session: Mutex::new(None), refused: Mutex::new(None),
            found: Default::default(), fetching: Mutex::new(()), hashes: Default::default(), left: Mutex::new(None),
        }
    }

    // ---- asking ----

    /// One question, and its answer whatever it says. The key and the login only ever go to their own API: a redirect is
    /// followed by hand, and only within it.
    fn ask(&self, method: &str, url: &str, token: Option<&str>, body: Option<&Value>) -> Result<(u16, Value), Fail> {
        static HTTP: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let http = HTTP.get_or_init(|| ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(5)).timeout(Duration::from_secs(7)).user_agent(AGENT).build());
        let host = |url: &str| url.split('/').take(3).collect::<Vec<_>>().join("/");
        let (mut url, mut again) = (url.to_string(), true);
        for _ in 0..5 {
            let mut request = http.request(method, &url).set("Api-Key", &self.key).set("Accept", "*/*");
            if let Some(t) = token { request = request.set("Authorization", &format!("Bearer {t}")); }
            let reply = match body {
                Some(b) => request.set("Content-Type", "application/json").send_string(&b.to_string()),
                None => request.call(),
            };
            let reply = match reply {
                Ok(r) | Err(ureq::Error::Status(_, r)) => r,
                Err(_) => return Err(Fail::Offline),
            };
            let status = reply.status();
            if (300..400).contains(&status) {
                let to = reply.header("Location").and_then(|to| addons::redirect(&url, to)).filter(|to| body.is_none() && host(to) == host(&url));
                match to { Some(to) => { url = to; continue; } None => return Err(Fail::Offline) }
            }
            // Both pass by themselves: the first is five questions in a second.
            if (status == 429 || status >= 500 && !body.is_some()) && again {
                again = false;
                std::thread::sleep(Duration::from_millis(1100));
                continue;
            }
            if status == 429 { return Err(Fail::Busy); }
            let mut text = Vec::new();
            reply.into_reader().take(LARGEST).read_to_end(&mut text).map_err(|_| Fail::Offline)?;
            return Ok((status, serde_json::from_slice(&text).unwrap_or(Value::Null)));
        }
        Err(Fail::Offline)
    }

    /// The person's token, signing in when there is none. None: nobody is to be signed in.
    fn token(&self, account: &Account) -> Result<Option<(String, String)>, Fail> {
        if !account.signed() { return Ok(None); }
        let mark = account.mark();
        let mut session = self.session.lock().unwrap();
        if let Some(s) = session.as_ref().filter(|s| s.mark == mark && s.at.elapsed() < TOKEN) { return Ok(Some((s.token.clone(), s.base.clone()))); }
        *session = None;
        if self.refused.lock().unwrap().as_deref() == Some(&mark) { return Err(Fail::SignIn); }
        let (status, v) = self.ask("POST", &format!("{}/login", self.base), None, Some(&json!({ "username": account.username, "password": account.password })))?;
        let token = match (status, v["token"].as_str()) {
            (200, Some(t)) if !t.is_empty() => t.to_string(),
            (400 | 401, _) => {
                *self.refused.lock().unwrap() = Some(mark);
                return Err(Fail::SignIn);
            }
            (403, _) => return Err(Fail::Key),
            _ => return Err(Fail::Busy),
        };
        // Someone who pays them has a host of their own. No other name gets the token.
        let base = v["base_url"].as_str().filter(|h| HOSTS.contains(h)).map_or_else(|| self.base.clone(), |h| format!("https://{h}/api/v1"));
        *session = Some(Session { mark, token: token.clone(), base: base.clone(), at: Instant::now() });
        Ok(Some((token, base)))
    }

    /// Ends the session, there too. Nothing depends on their answer.
    fn sign_out(&self) {
        let Some(s) = self.session.lock().unwrap().take() else { return };
        let _ = self.ask("DELETE", &format!("{}/logout", s.base), Some(&s.token), None);
    }

    /// What there is for a title in one language, the first to try first.
    fn search(&self, title: &Title, language: &str, hash: Option<&str>) -> Result<Arc<Vec<Value>>, Fail> {
        let Some(mut q) = title.asked() else { return Ok(Default::default()) };
        q.insert("languages", language.into());
        if let Some(h) = hash { q.insert("moviehash", h.into()); }
        // In order and in lower case, or they send us round by another address.
        let q = q.iter().map(|(k, v)| format!("{k}={}", crate::search::enc(v).replace("%20", "+"))).collect::<Vec<_>>().join("&");
        if let Some((_, _, had)) = self.found.lock().unwrap().iter().find(|(of, at, _)| *of == q && at.elapsed() < FOUND) { return Ok(had.clone()); }
        let (status, v) = self.ask("GET", &format!("{}/subtitles?{q}", self.base), None, None)?;
        match status {
            200 => {}
            401 | 403 => return Err(Fail::Key),
            _ => return Err(Fail::Busy),
        }
        let rows = Arc::new(rows(&v, language));
        let mut found = self.found.lock().unwrap();
        found.retain(|(of, at, _)| *of != q && at.elapsed() < FOUND);
        if found.len() >= 30 { found.remove(0); }
        found.push((q, Instant::now(), rows.clone()));
        Ok(rows)
    }

    /// Every language's, in the order they were chosen. One that fails doesn't hide the others.
    fn find(&self, account: &Account, title: &Title, hash: Option<&str>) -> Result<Vec<Value>, Fail> {
        if self.key.is_empty() { return Err(Fail::NoKey); }
        if !account.on { return Err(Fail::Off); }
        let (mut out, mut failed, until) = (Vec::new(), None, Instant::now() + Duration::from_secs(18));
        let order = account.search_languages();
        for language in &order {
            if Instant::now() > until { break; }
            match self.search(title, language, hash) {
                Ok(rows) => out.extend(rows.iter().cloned()),
                Err(e) => { failed = Some(e); if matches!(failed, Some(Fail::Key | Fail::Offline)) { break; } }
            }
        }
        for row in &mut out {
            row["here"] = json!(row["file"].as_i64().is_some_and(|f| self.path(f).is_file()));
        }
        match failed { Some(e) if out.is_empty() => Err(e), _ => Ok(out) }
    }

    /// The file behind one of those, from this device when it has it.
    fn fetch(&self, account: &Account, k: &str, meta: Meta) -> Result<Vec<read::Cue>, Fail> {
        let _one = self.fetching.lock().unwrap();
        let path = self.path(meta.file);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => {
                if self.key.is_empty() { return Err(Fail::NoKey); }
                if !account.on { return Err(Fail::Off); }
                let bytes = self.download(account, meta.file)?;
                // It has been counted, so even one that can't be read is kept. A page that says it's gone isn't one.
                if read::decode(&bytes, "en").is_none_or(|t| !t.contains("-->")) { return Err(Fail::Broken); }
                let _ = std::fs::create_dir_all(&self.dir);
                let part = path.with_extension("part");
                if let Err(e) = std::fs::write(&part, &bytes).and_then(|_| std::fs::rename(&part, &path)) { eprintln!("subtitles: couldn't keep one: {e}"); }
                bytes
            }
        };
        let cues = read_cues(&bytes, &meta.language)?;
        let file = meta.file;
        self.change(k, |c| {
            c.have.retain(|m| m.file != file);
            c.have.push(meta);
            c.chosen = Some(file);
        });
        Ok(cues)
    }

    fn download(&self, account: &Account, file: i64) -> Result<Vec<u8>, Fail> {
        let mut again = true;
        let link = loop {
            let signed = self.token(account)?;
            let base = signed.as_ref().map_or(&self.base, |s| &s.1);
            let (status, v) = self.ask("POST", &format!("{base}/download"), signed.as_ref().map(|s| s.0.as_str()), Some(&json!({ "file_id": file })))?;
            let says = v["message"].as_str().unwrap_or("").to_lowercase();
            if let Some(left) = v["remaining"].as_i64() { *self.left.lock().unwrap() = Some((account.mark(), left.max(0))); }
            if let (200, Some(link)) = (status, v["link"].as_str().filter(|l| !l.is_empty())) { break link.to_string(); }
            // The login's token ran out before its time.
            if signed.is_some() && (status == 401 || says.contains("invalid token")) {
                *self.session.lock().unwrap() = None;
                if again { again = false; continue; }
                return Err(Fail::SignIn);
            }
            return Err(match status {
                _ if v["remaining"].as_i64().is_some_and(|n| n <= 0) => {
                    let when: String = v["reset_time"].as_str().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric() || *c == ' ').take(40).collect();
                    Fail::Limit(when.trim().to_string(), signed.is_some())
                }
                // Nobody is signed in, and this address may not without.
                401 => Fail::Limit(String::new(), false),
                403 => Fail::Key,
                404 | 406 | 410 => Fail::Gone,
                _ => Fail::Busy,
            });
        };
        // What the link leads to is a plain file: neither the key nor the login goes with it.
        if !link.starts_with("https://") && !self.base.starts_with("http://127.0.0.1") { return Err(Fail::Gone); }
        static FILES: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let http = FILES.get_or_init(|| ureq::AgentBuilder::new().redirects(4).timeout_connect(Duration::from_secs(5)).timeout(Duration::from_secs(7)).user_agent(AGENT).build());
        let mut last = Fail::Offline;
        // The link can be used again without counting again.
        for _ in 0..2 {
            match http.get(&link).call() {
                Ok(r) => {
                    let mut out = Vec::new();
                    if r.into_reader().take(LARGEST).read_to_end(&mut out).is_ok() { return Ok(out); }
                }
                Err(ureq::Error::Status(404 | 410, _)) => return Err(Fail::Gone),
                Err(ureq::Error::Status(..)) => last = Fail::Busy,
                Err(_) => {}
            }
        }
        Err(last)
    }

    // ---- what is kept ----

    fn path(&self, file: i64) -> PathBuf {
        self.dir.join(format!("{file}.srt"))
    }

    fn with_kept<R>(&self, f: impl FnOnce(&mut Vec<Held>) -> R) -> R {
        let mut kept = self.kept.lock().unwrap();
        f(kept.get_or_insert_with(|| std::fs::read(self.dir.join("kept.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()))
    }

    fn change(&self, k: &str, f: impl FnOnce(&mut Held)) {
        self.with_kept(|all| {
            let mut copy = all.iter().position(|c| c.k == k).map_or_else(|| Held { k: k.into(), ..Default::default() }, |i| all.remove(i));
            f(&mut copy);
            if !copy.have.is_empty() { all.push(copy); }
            let over = all.len().saturating_sub(COPIES);
            let gone: Vec<Held> = all.drain(..over).collect();
            for m in gone.iter().flat_map(|c| &c.have) {
                if !all.iter().any(|c| c.have.iter().any(|x| x.file == m.file)) { let _ = std::fs::remove_file(self.path(m.file)); }
            }
            let _ = std::fs::create_dir_all(&self.dir);
            if let Err(e) = crate::link::write_kept(&self.dir.join("kept.json"), &json!(all).to_string()) { eprintln!("subtitles: can't write what is kept: {e}"); }
        });
    }

    /// What a copy has here, with the lines of the ones that are on.
    fn kept(&self, k: &str) -> Value {
        let copy = self.with_kept(|all| all.iter().find(|c| c.k == k).cloned()).unwrap_or_default();
        let have: Vec<&Meta> = copy.have.iter().filter(|m| self.path(m.file).is_file()).collect();
        let on = have.iter().find(|m| Some(m.file) == copy.chosen);
        let track = on.and_then(|m| {
            let cues = read_cues(&std::fs::read(self.path(m.file)).ok()?, &m.language).ok()?;
            Some(track(m, &cues))
        });
        json!({ "have": have, "track": track })
    }

    /// Puts one of a copy's on, or none.
    fn choose(&self, k: &str, file: Option<i64>) -> Value {
        if self.with_kept(|all| all.iter().any(|c| c.k == k)) {
            self.change(k, |c| c.chosen = file.filter(|f| c.have.iter().any(|m| m.file == *f)));
        }
        self.kept(k)
    }

    fn status(&self, account: &Account) -> Value {
        let left = self.left.lock().unwrap().as_ref().filter(|(of, _)| *of == account.mark()).map(|l| l.1);
        json!({ "available": !self.key.is_empty(), "on": account.on, "username": account.username, "languages": account.languages, "prefer": account.prefer, "left": left,
            "refused": account.signed() && self.refused.lock().unwrap().as_deref() == Some(&account.mark()) })
    }

    // ---- which file it is ----

    /// The hash subtitles are filed under, of a file here or on the home server. Never of a playlist's or an add-on's: that
    /// would take the one stream there is.
    fn hash(&self, core: &Core, k: &str) -> Option<String> {
        let id = k.strip_prefix("own:").filter(|id| !id.starts_with("jf-"))?;
        if let Some(had) = self.hashes.lock().unwrap().get(k) { return had.clone(); }
        let ends = match core.media.as_ref().and_then(|m| m.file(id)) {
            Some(path) => ends(&path),
            None => core.api.remote_media.ends(core, id, END),
        };
        // One that couldn't be read now may be later.
        let hash = moviehash(ends.as_ref()?);
        let mut hashes = self.hashes.lock().unwrap();
        if hashes.len() > 500 { hashes.clear(); }
        hashes.insert(k.into(), hash.clone());
        hash
    }

    // ---- the routes ----

    fn answer(&self, core: &Core, what: &str, query: &HashMap<String, String>, body: Option<&[u8]>) -> Option<Value> {
        let account = core.link.synced(|s| Account::of(s.settings.get(SETTING)));
        let q = |k: &str| query.get(k).map_or("", String::as_str);
        let n = |k: &str| q(k).parse::<i64>().ok();
        let Some(body) = body else {
            return Some(match what {
                "" => self.status(&account),
                "kept" => {
                    let mut kept = self.kept(q("k"));
                    kept["status"] = self.status(&account);
                    kept
                }
                "find" => {
                    let title = Title { tmdb: n("tmdb"), show: q("show") == "1", at: n("s").zip(n("e")), name: q("title").chars().take(120).collect() };
                    let hash = if account.on && !self.key.is_empty() { self.hash(core, q("k")) } else { None };
                    match self.find(&account, &title, hash.as_deref()) {
                        Ok(rows) => json!({ "rows": rows, "by_name": title.tmdb.is_none_or(|id| id <= 0 || id >= MADE_UP), "status": self.status(&account) }),
                        Err(e) => e.answer(),
                    }
                }
                _ => return None,
            });
        };
        let v: Value = serde_json::from_slice(body).unwrap_or_default();
        let k = v["k"].as_str().unwrap_or("");
        let keep = |account: Account| match core.link.put_record("st", SETTING, account.setting()) {
            Ok(()) => self.status(&account),
            Err(e) => json!({ "error": e }),
        };
        Some(match what {
            "get" => {
                let Some(meta) = serde_json::from_value::<Meta>(v.clone()).ok().filter(|m| m.file > 0 && !k.is_empty()) else { return Some(Fail::Gone.answer()) };
                match self.fetch(&account, k, meta.clone()) {
                    Ok(cues) => json!({ "track": track(&meta, &cues), "have": self.kept(k)["have"], "status": self.status(&account) }),
                    Err(e) => e.answer(),
                }
            }
            "choose" => self.choose(k, v["file"].as_i64()),
            "set" => {
                let mut to = account;
                to.apply(&v);
                keep(to)
            }
            "sign-in" => {
                let text = |k: &str| v[k].as_str().unwrap_or("");
                let to = Account { on: true, username: text("username").trim().into(), password: text("password").into(), ..account };
                if !to.signed() {
                    let mut answer = messages::value(messages::SUBTITLES_SIGN_IN_REQUIRED, "Type your OpenSubtitles username and password.");
                    answer["why"] = json!("sign-in");
                    return Some(answer);
                }
                // Asked for by hand: it may have been put right there.
                *self.refused.lock().unwrap() = None;
                match if self.key.is_empty() { Err(Fail::NoKey) } else { self.token(&to) } {
                    Ok(_) => keep(to),
                    Err(e) => e.answer(),
                }
            }
            "sign-out" => {
                self.sign_out();
                keep(Account { username: String::new(), password: String::new(), ..account })
            }
            _ => return None,
        })
    }
}

fn read_cues(bytes: &[u8], language: &str) -> Result<Vec<read::Cue>, Fail> {
    let cues = read::cues(&read::decode(bytes, language).ok_or(Fail::Letters)?);
    if cues.is_empty() { Err(Fail::Broken) } else { Ok(cues) }
}

fn track(meta: &Meta, cues: &[read::Cue]) -> Value {
    json!({ "meta": meta, "cues": cues })
}

/// Their answer as the list shows it. One in several files is for a film in several files, which nothing here is.
fn rows(v: &Value, language: &str) -> Vec<Value> {
    let mut out: Vec<(_, Meta)> = Vec::new();
    for a in v["data"].as_array().into_iter().flatten().map(|d| &d["attributes"]) {
        let files = a["files"].as_array().map_or(&[][..], Vec::as_slice);
        let ([file], true) = (files, a["nb_cd"].as_i64().is_none_or(|n| n <= 1)) else { continue };
        let Some(id) = file["file_id"].as_i64().filter(|id| *id > 0) else { continue };
        if out.iter().any(|(_, m)| m.file == id) { continue; }
        let on = |k: &str| a[k] == true;
        let text = |v: &Value| v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect::<String>();
        let name = Some(text(&a["release"])).filter(|n| !n.is_empty()).unwrap_or_else(|| text(&file["file_name"]));
        let made = if on("machine_translated") { "machine" } else if on("ai_translated") { "ai" } else { "" };
        let meta = Meta { file: id, language: a["language"].as_str().unwrap_or(language).to_ascii_lowercase(), name, exact: on("moviehash_match"), hearing: on("hearing_impaired"), forced: on("foreign_parts_only"), made: made.into() };
        let rank = (!meta.exact, made == "machine", made == "ai", meta.forced, meta.hearing, !on("from_trusted"), std::cmp::Reverse(a["download_count"].as_i64().unwrap_or(0)));
        out.push((rank, meta));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().take(SHOWN).map(|(_, m)| json!(m)).collect()
}

/// A file's size, and its first and last 64 KB.
pub(super) type Ends = (u64, Vec<u8>, Vec<u8>);

fn ends(path: &Path) -> Option<Ends> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    if size < END { return None; }
    let (mut head, mut tail) = (vec![0; END as usize], vec![0; END as usize]);
    f.read_exact(&mut head).ok()?;
    f.seek(SeekFrom::Start(size - END)).ok()?;
    f.read_exact(&mut tail).ok()?;
    Some((size, head, tail))
}

/// Their "moviehash": the size, and both ends added up as 64-bit numbers. None for a size they don't file any under.
fn moviehash((size, head, tail): &Ends) -> Option<String> {
    if !(131_073..9_000_000_000).contains(size) || head.len() != END as usize || tail.len() != END as usize { return None; }
    let sum = head.chunks_exact(8).chain(tail.chunks_exact(8)).fold(*size, |sum, b| sum.wrapping_add(u64::from_le_bytes(b.try_into().unwrap_or_default())));
    Some(format!("{sum:016x}"))
}

impl Api {
    /// /api/subtitles…, answered from a thread of its own: OpenSubtitles may take its time, and nothing else waits for it.
    pub fn subtitles_reply(&self, request: tiny_http::Request, what: &str, query: HashMap<String, String>, body: Vec<u8>) {
        let (core, what) = (self.core.get().and_then(std::sync::Weak::upgrade), what.to_string());
        static ASKING: crate::library::Room = crate::library::Room::new(8);
        crate::library::in_room(&ASKING, request, move |request| {
            let found = core.and_then(|core| core.api.subtitles.answer(&core, &what, &query, (!body.is_empty()).then_some(&body[..])));
            let (code, body) = found.map_or_else(|| (404, messages::value(messages::API_NO_SUCH_API, "no such API")), |v| (200, v));
            let mut reply = tiny_http::Response::from_string(body.to_string()).with_status_code(code);
            for (name, value) in [("Content-Type", "application/json; charset=utf-8"), ("Access-Control-Allow-Origin", "*")] {
                reply = reply.with_header(tiny_http::Header::from_bytes(name, value).unwrap());
            }
            let _ = request.respond(reply);
        });
    }
}

#[cfg(test)]
mod tests;

/// The preferred language is searched first, once, without rewriting the saved list or passing five searches.
#[cfg(test)]
mod prefer_tests {
    use super::*;

    /// A pretend OpenSubtitles that records the questions and answers with no rows.
    fn serve() -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for mut r in server.incoming_requests() {
                let mut body = String::new();
                let _ = r.as_reader().read_to_string(&mut body);
                log.lock().unwrap().push(r.url().to_string());
                let _ = r.respond(tiny_http::Response::from_data(br#"{"data":[]}"#).with_status_code(200));
            }
        });
        (base, asked)
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jasktv-subtitles-prefer-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn languages_asked(asked: &Arc<std::sync::Mutex<Vec<String>>>) -> Vec<String> {
        asked.lock().unwrap().iter().filter_map(|u| u.split("languages=").nth(1)?.split('&').next().map(str::to_owned)).collect()
    }

    #[test]
    fn a_preferred_language_is_searched_first_and_the_saved_list_stays_as_it_was() {
        let (base, asked) = serve();
        let dir = folder("order");
        let account = Account { on: true, prefer: "es".into(), languages: vec!["en".into(), "fr".into()], ..Default::default() };
        let title = Title { tmdb: Some(603), ..Default::default() };
        Subtitles::with(&dir, &base, "app").find(&account, &title, None).unwrap();
        assert_eq!(languages_asked(&asked), ["es", "en", "fr"]);
        assert_eq!(account.languages, ["en", "fr"], "the saved list is not rewritten");
        // One already in the list is searched once, where the preferred language puts it. Each case has its own
        // `Subtitles`, so a remembered answer from the one before cannot hide the order this one asks for.
        asked.lock().unwrap().clear();
        let both = Account { prefer: "fr".into(), ..account };
        Subtitles::with(&dir, &base, "app").find(&both, &title, None).unwrap();
        assert_eq!(languages_asked(&asked), ["fr", "en"]);
        // A preferred language takes one of the five places, never a sixth.
        asked.lock().unwrap().clear();
        let full = Account { on: true, prefer: "de".into(), languages: vec!["en".into(), "fr".into(), "it".into(), "pt".into(), "ru".into()], ..Default::default() };
        Subtitles::with(&dir, &base, "app").find(&full, &title, None).unwrap();
        assert_eq!(languages_asked(&asked), ["de", "en", "fr", "it", "pt"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_preferred_language_lives_in_the_account_setting_and_status() {
        let (base, _) = serve();
        let dir = folder("setting");
        let s = Subtitles::with(&dir, &base, "app");
        let a = Account::of(Some(&json!({ "on": true, "languages": ["en", "fr"], "prefer": "PT-BR" })));
        assert_eq!((a.prefer.as_str(), a.languages.clone()), ("pt-br", vec!["en".to_string(), "fr".to_string()]));
        assert_eq!(a.setting()["prefer"], "pt-br");
        assert_eq!(Account::of(Some(&a.setting())), a, "the setting round trips");
        let st = s.status(&a);
        assert_eq!((st["prefer"].as_str(), st["languages"].clone()), (Some("pt-br"), json!(["en", "fr"])));
        assert_eq!(Account::of(Some(&json!({}))).prefer, "");
        assert_eq!(Account::of(Some(&json!({ "prefer": "not a code!" }))).prefer, "");
        // A partial body that says nothing of prefer keeps what is there; an empty one clears it.
        let mut kept = a.clone();
        kept.apply(&json!({ "on": false }));
        assert_eq!((kept.on, kept.prefer.as_str(), kept.languages.clone()), (false, "pt-br", vec!["en".to_string(), "fr".to_string()]));
        kept.apply(&json!({ "prefer": "" }));
        assert_eq!(kept.prefer, "");
    }
}
