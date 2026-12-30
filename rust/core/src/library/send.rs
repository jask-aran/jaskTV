//! A finished copy sent to the account's media server. It goes in parts, each from where the server says it is, so a break
//! costs one part. Both ends then read their whole file and compare; only after that, and only when it was to be moved,
//! does the one here go. The server's side is receive.rs.
use super::{called, filing, now_ms, said, Item, Library, Meter, LONGEST, TRIES, UNREACHED};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

/// How much goes at once: it is held in memory on both sides.
const PART: usize = if cfg!(test) { 50_000 } else if cfg!(target_os = "android") { 2 << 20 } else { 4 << 20 };
/// Between two looks at whether the server has read its file.
const ASK_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 1_000 });

/// How the sending of a copy stands.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct Copying {
    /// "queued", "running", "checking", "done" (it is there too) or "failed".
    pub state: String,
    /// Why a queued one waits: "network", "mobile", or "room" on the server.
    pub waiting: Option<String>,
    /// The server's name.
    pub to: String,
    /// The one here goes when it is there.
    pub moves: bool,
    pub got: u64,
    pub speed: u64,
    pub error: Option<String>,
}

/// One address of the server.
#[derive(Clone)]
pub(crate) struct Place { pub base: String, pub secret: String, pub name: String }
/// The server's addresses, nearest first, and this device's id and name.
pub(crate) type Servers = Box<dyn Fn() -> (Vec<Place>, (String, String)) + Send>;

enum Out {
    Done,
    /// Stopped, or taken out.
    Left,
    Later(&'static str, String),
    Never(String),
}

fn sent<T>(r: Result<T, ureq::Error>) -> Result<T, Out> {
    r.map_err(|e| match e {
        ureq::Error::Status(401 | 403, _) => Out::Later("network", "The server didn’t accept this device.".into()),
        ureq::Error::Status(404, _) => Out::Never("The server has an older version of jaskTV. Update it first.".into()),
        ureq::Error::Status(507, _) => Out::Later("room", "There isn’t enough room on the server.".into()),
        ureq::Error::Status(429 | 500.., _) => Out::Later("network", "The server couldn’t take it just now.".into()),
        ureq::Error::Status(code, r) => {
            let v: Value = r.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            Out::Never(v["error"].as_str().map_or_else(|| format!("The server refused it (HTTP {code})."), Into::into))
        }
        e => Out::Later("network", format!("The server couldn’t be reached: {}", e.kind())),
    })
}

fn answer(r: ureq::Response) -> Result<Value, Out> {
    r.into_string().ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or_else(|| Out::Later("network", "The server’s answer broke off.".into()))
}

impl Library {
    /// Sends a finished copy to the media server; `moves`: the one here is deleted once it is there.
    pub fn send(&self, id: &str, moves: bool) -> Result<(), String> {
        let to = self.servers.lock().unwrap().as_ref().and_then(|s| s().0.first().map(|p| p.name.clone())).ok_or("There is no media server to send it to.")?;
        let mut items = self.items.lock().unwrap();
        let i = items.iter_mut().find(|i| i.id == id && i.state == "done").ok_or("Only a finished download can be sent.")?;
        if i.copying.as_ref().is_some_and(|c| matches!(c.state.as_str(), "running" | "checking")) { return Ok(()); }
        i.copying = Some(Copying { state: "queued".into(), to, moves, ..Default::default() });
        self.save(&items);
        drop(items);
        self.sends.notify_all();
        Ok(())
    }

    /// Stops sending one. What the server has of it stays there for the next time.
    pub fn stop_sending(&self, id: &str) -> bool {
        let mut items = self.items.lock().unwrap();
        let Some(i) = items.iter_mut().find(|i| i.id == id && i.copying.as_ref().is_some_and(|c| c.state != "done")) else { return false };
        i.copying = None;
        self.save(&items);
        self.sends.notify_all();
        true
    }

    /// Sends what is asked for, one at a time, for as long as core runs.
    pub fn send_all(&self) {
        // In a row, for the one that is on.
        let mut off: std::collections::HashMap<String, (u32, Instant)> = Default::default();
        loop {
            let item = self.next_to_send(&off);
            let got = item.copying.as_ref().map_or(0, |c| c.got);
            let out = self.send_one(&item);
            let mut remove = false;
            let mut items = self.items.lock().unwrap();
            off.retain(|id, _| items.iter().any(|i| i.id == *id));
            if let Some(c) = items.iter_mut().find(|i| i.id == item.id).and_then(|i| i.copying.as_mut()) {
                c.speed = 0;
                if c.got > got { off.remove(&item.id); }
                let times = off.get(&item.id).map_or(0, |(n, _)| *n) + 1;
                match out {
                    Out::Done => { (c.state, c.error, c.waiting) = ("done".into(), None, None); remove = c.moves; off.remove(&item.id); }
                    Out::Left => c.state = "queued".into(),
                    Out::Later(why, _) if times < TRIES => {
                        (c.state, c.waiting) = ("queued".into(), Some(why.into()));
                        off.insert(item.id.clone(), (times, Instant::now() + UNREACHED * times.min(LONGEST)));
                    }
                    Out::Later(_, e) | Out::Never(e) => {
                        eprintln!("library: {} can't be sent: {e}", called(&item));
                        (c.state, c.error, c.waiting) = ("failed".into(), Some(e), None);
                        off.remove(&item.id);
                    }
                }
            }
            self.save(&items);
            drop(items);
            self.say(None);
            if remove {
                self.remove(&item.id);
                if let Some(f) = self.on_done.lock().unwrap().as_ref() { f(); }
            }
        }
    }

    fn next_to_send(&self, off: &std::collections::HashMap<String, (u32, Instant)>) -> Item {
        let mut items = self.items.lock().unwrap();
        loop {
            let mobile = !self.choices.lock().unwrap().mobile && (*self.on_mobile.lock().unwrap())();
            let mut waits = false;
            for i in items.iter_mut().filter(|i| i.state == "done" && i.copying.as_ref().is_some_and(|c| c.state == "queued")) {
                let later = off.get(&i.id).is_some_and(|(_, until)| Instant::now() < *until);
                let whole = i.clone();
                let Some(c) = i.copying.as_mut() else { continue };
                waits = true;
                if mobile { c.waiting = Some("mobile".into()); continue; }
                if later { continue; }
                (c.state, c.waiting) = ("running".into(), None);
                return whole;
            }
            items = if waits { self.sends.wait_timeout(items, super::LOOK).unwrap().0 } else { self.sends.wait(items).unwrap() };
        }
    }

    /// Notes how far it is. False: it was stopped.
    fn sending(&self, id: &str, change: impl FnOnce(&mut Copying)) -> bool {
        let mut on = false;
        self.set(id, |i| if let Some(c) = i.copying.as_mut().filter(|c| matches!(c.state.as_str(), "running" | "checking")) { change(c); on = true; });
        self.say(None);
        on
    }

    fn send_one(&self, item: &Item) -> Out {
        self.try_sending(item).unwrap_or_else(|e| e)
    }

    fn try_sending(&self, item: &Item) -> Result<Out, Out> {
        let path = self.place(item);
        let away = |e: std::io::Error| Out::Never(format!("Its file can’t be read: {}", said(&e)));
        let mut file = std::fs::File::open(&path).map_err(away)?;
        let size = file.metadata().map_err(away)?.len();
        let http = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout_read(Duration::from_secs(60)).timeout_write(Duration::from_secs(60)).build();
        let (places, (me, name)) = self.servers.lock().unwrap().as_ref().map(|s| s()).unwrap_or_default();
        let what = json!({ "origin": format!("{me}:{}", item.id), "from": name, "size": size, "ext": path.extension().and_then(|e| e.to_str()), "kind": item.kind, "tmdb": item.tmdb,
            "title": item.title, "year": item.year, "season": item.season, "episode": item.episode, "episode_title": item.episode_title, "label": item.label, "poster": item.poster });
        // The first of its addresses that answers.
        let mut last = Out::Later("network", "There is no media server to send it to.".into());
        let mut begun = None;
        for p in places {
            let ask = http.post(&format!("{}/api/receive", p.base)).set("Authorization", &format!("Bearer {}", p.secret)).set("Content-Type", "application/json");
            match sent(ask.send_string(&what.to_string())).and_then(answer) {
                Ok(v) => { begun = Some((p, v)); break; }
                Err(e @ Out::Never(_)) => return Err(e),
                Err(e) => last = e,
            }
        }
        let Some((server, v)) = begun else { return Err(last) };
        if v["done"] == true { return Ok(Out::Done); }
        let rid = v["id"].as_str().filter(|i| !i.is_empty()).ok_or_else(|| Out::Never("The server’s answer makes no sense.".into()))?.to_string();
        let post = |rest: &str| http.post(&format!("{}/api/receive/{rid}{rest}", server.base)).set("Authorization", &format!("Bearer {}", server.secret)).set("Content-Type", "application/octet-stream");
        let mut have = v["have"].as_u64().unwrap_or(0);
        let mut meter = Meter::new(have, Default::default());
        if !self.sending(&item.id, |c| c.got = have) { return Ok(Out::Left); }
        let mut buf = vec![0u8; PART];
        while have < size {
            file.seek(SeekFrom::Start(have)).map_err(away)?;
            let n = (size - have).min(PART as u64) as usize;
            file.read_exact(&mut buf[..n]).map_err(away)?;
            let said = match post(&format!("?at={have}")).send_bytes(&buf[..n]) {
                Ok(r) => answer(r)?,
                // It has more or less of it than we thought: from there.
                Err(ureq::Error::Status(409, r)) => answer(r)?,
                Err(e) => return Err(sent::<()>(Err(e)).unwrap_err()),
            };
            have = said["have"].as_u64().filter(|h| *h <= size).ok_or_else(|| Out::Never("The server’s answer makes no sense.".into()))?;
            let elapsed = meter.shown.elapsed().as_secs_f64();
            if elapsed > 0.5 {
                let now = have.saturating_sub(meter.last) as f64 / elapsed;
                meter.speed = if meter.speed == 0.0 { now } else { meter.speed * 0.7 + now * 0.3 };
                (meter.shown, meter.last) = (Instant::now(), have);
            }
            if !self.sending(&item.id, |c| (c.got, c.speed) = (have, meter.speed as u64)) { return Ok(Out::Left); }
            if !self.choices.lock().unwrap().mobile && (*self.on_mobile.lock().unwrap())() { return Err(Out::Later("mobile", String::new())); }
        }
        drop(file);
        drop(buf);
        for (words, rest) in filing::beside(&path) {
            let Ok(text) = std::fs::read(&words) else { continue };
            if text.len() > super::receive::WORDS_MOST { continue; }
            sent(post(&format!("/words?name={}", crate::search::enc(&rest))).send_bytes(&text))?;
        }
        if !self.sending(&item.id, |c| (c.state, c.speed) = ("checking".into(), 0)) { return Ok(Out::Left); }
        self.set(&item.id, |i| i.updated_at = now_ms());
        let sum = sum_of(&path, || self.sending(&item.id, |_| {})).map_err(away)?;
        let Some(sum) = sum else { return Ok(Out::Left) };
        // It reads its own from the disk, which takes a while: asked again until it knows.
        loop {
            let v = sent(post(&format!("/end?sha256={sum}&size={size}")).send_bytes(&[])).and_then(answer)?;
            if v["done"] == true { return Ok(Out::Done); }
            if let Some(e) = v["error"].as_str() { return Err(Out::Never(e.into())); }
            if !self.sending(&item.id, |_| {}) { return Ok(Out::Left); }
            std::thread::sleep(ASK_AGAIN);
        }
    }
}

/// A file's SHA-256, read from the disk. None: `on` said to stop.
pub(super) fn sum_of(path: &Path, on: impl Fn() -> bool) -> std::io::Result<Option<String>> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path)?;
    let (mut sum, mut buf, mut n) = (Sha256::new(), vec![0u8; 1 << 20], 0u64);
    loop {
        let got = file.read(&mut buf)?;
        if got == 0 { break; }
        sum.update(&buf[..got]);
        n += got as u64;
        if n % (64 << 20) < got as u64 && !on() { return Ok(None); }
    }
    Ok(Some(sum.finalize().iter().map(|b| format!("{b:02x}")).collect()))
}
