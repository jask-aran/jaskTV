//! What went wrong on any of the account's devices, kept on all of them, so it can be read at home when it happened
//! elsewhere. It goes the way of "who is watching" (relay.rs): sealed with the account key, passed on by the account
//! server and not kept there. What nobody heard is told again when a device connects, for a day.
//!
//! GET /api/faults lists them, newest last; each is a line in the app's log too. Never with an address: they hold logins.

use crate::Core;
use serde_json::{json, Value};
use std::sync::Mutex;

/// How many are kept.
const KEPT: usize = 200;
/// How many of its own a device tells again when it connects, and how old they may be.
const AGAIN: (usize, i64) = (8, 24 * 3_600_000);
/// The same one within this long is one.
const SAME: i64 = 10 * 60_000;

#[derive(Default)]
struct Faults {
    all: Vec<Value>,
    /// Those still to be told, by their id.
    due: Vec<String>,
    read: bool,
}

static FAULTS: Mutex<Option<Faults>> = Mutex::new(None);

fn file() -> std::path::PathBuf { crate::base_dir().join("cache").join("faults.json") }

fn with<T>(f: impl FnOnce(&mut Faults) -> T) -> T {
    let mut all = FAULTS.lock().unwrap();
    let faults = all.get_or_insert_with(Faults::default);
    if !faults.read {
        faults.read = true;
        if !cfg!(test) { faults.all = std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(); }
    }
    f(faults)
}

/// Without addresses, and not long.
fn clean(s: &str) -> String {
    let words: Vec<&str> = s.split_whitespace().map(|w| if w.contains("://") { "<address>" } else { w }).collect();
    words.join(" ").chars().filter(|c| !c.is_control()).take(300).collect()
}

/// As it is kept, whoever sent it.
fn tidy(f: &Value) -> Option<Value> {
    let text = |k: &str| clean(f[k].as_str().unwrap_or(""));
    (!text("id").is_empty() && !text("what").is_empty()).then(|| json!({ "id": text("id"), "at": f["at"].as_i64().unwrap_or(0),
        "name": text("name"), "system": text("system"), "version": text("version"), "what": text("what"), "title": text("title"), "key": text("key") }))
}

impl Faults {
    /// False: it is known already.
    fn add(&mut self, f: Value) -> bool {
        if self.all.iter().any(|o| o["id"] == f["id"]) { return false; }
        eprintln!("fault on {} ({} {}): {} [{}]", f["name"].as_str().unwrap_or(""), f["system"].as_str().unwrap_or(""), f["version"].as_str().unwrap_or(""),
            f["what"].as_str().unwrap_or(""), f["title"].as_str().unwrap_or(""));
        self.all.push(f);
        let over = self.all.len().saturating_sub(KEPT);
        self.all.drain(..over);
        if !cfg!(test) {
            let part = file().with_extension("part");
            let _ = serde_json::to_vec(&self.all).map(|b| std::fs::write(&part, b).and_then(|()| std::fs::rename(&part, file())));
        }
        true
    }

    fn note(&mut self, what: &str, playing: &Value, now: i64) -> bool {
        let what = clean(what);
        let item = &playing["item"];
        let title = [&playing["title"], &playing["detail"]].iter().filter_map(|t| t.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ");
        // Its own have no name until they are told: the account knows what this device is called.
        let twice = |o: &Value| o["mine"] == true && o["what"] == what && o["title"] == clean(&title) && now - o["at"].as_i64().unwrap_or(0) < SAME;
        if self.all.iter().any(twice) { return false; }
        let id = jasktv_engine::random_hex(8);
        let key = ["kind", "playlist", "id"].iter().filter_map(|k| item[*k].as_str()).collect::<Vec<_>>().join("|");
        let f = json!({ "id": id, "at": now, "name": "this device", "system": std::env::consts::OS, "version": env!("CARGO_PKG_VERSION"), "what": what, "title": title, "key": key });
        let Some(mut f) = tidy(&f) else { return false };
        f["mine"] = json!(true);
        self.due.push(id);
        self.add(f)
    }

    fn due(&mut self, name: &str) -> Vec<Value> {
        let due = std::mem::take(&mut self.due);
        self.all.iter().filter(|f| due.iter().any(|d| f["id"] == **d)).map(|f| { let mut f = f.clone(); f["name"] = json!(name); f }).collect()
    }

    fn again(&mut self, now: i64) {
        let own = self.all.iter().rev().filter(|f| f["mine"] == true && now - f["at"].as_i64().unwrap_or(0) < AGAIN.1).take(AGAIN.0);
        self.due = own.filter_map(|f| f["id"].as_str().map(str::to_string)).collect();
    }
}

/// Something went wrong here, with what plays: the account's other devices are told. Said twice, it is told once.
pub fn note(what: &str) {
    let playing = crate::lanpeer::local_presence();
    if with(|f| f.note(what, &playing, crate::link::now_ms())) { crate::relay::wake(); }
}

/// What the live connection has to send of them now.
pub(crate) fn outgoing(name: &str) -> Vec<Value> { with(|f| f.due(name)) }

/// The live connection is there (again).
pub(crate) fn connected() { with(|f| f.again(crate::link::now_ms())); }

/// Another device of the account said what went wrong there.
pub(crate) fn heard(f: &Value) {
    if let Some(f) = tidy(f) { with(|all| all.add(f)); }
}

pub(crate) fn list(core: &Core) -> Value {
    let name = core.link.name();
    with(|f| json!({ "faults": f.all.iter().map(|f| { let mut f = f.clone(); if f["mine"] == true { f["name"] = json!(name); } f }).collect::<Vec<_>>() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_is_told_once_without_its_address_and_known_elsewhere_once() {
        let (mut mac, mut home) = (Faults { read: true, ..Default::default() }, Faults { read: true, ..Default::default() });
        let film = json!({ "title": "A film", "detail": "", "item": { "kind": "movie", "playlist": "p", "id": "1" } });
        assert!(mac.note("HTTP 460 at http://host/movie/user/pass/1.mkv", &film, 1_000));
        assert!(!mac.note("HTTP 460 at http://host/movie/user/pass/1.mkv", &film, 2_000), "the same again");
        let told = mac.due("Mac");
        assert_eq!((told.len(), &told[0]["what"], &told[0]["key"], &told[0]["name"]), (1, &json!("HTTP 460 at <address>"), &json!("movie|p|1"), &json!("Mac")));
        assert!(!told[0].to_string().contains("pass") && mac.due("Mac").is_empty());
        mac.again(3_000);
        let again = mac.due("Mac");
        assert_eq!(again, told, "to whoever wasn't there");
        assert!(home.add(tidy(&told[0]).unwrap()) && !home.add(tidy(&again[0]).unwrap()));
        assert!(home.all[0]["mine"].is_null(), "and isn't passed on");
        mac.again(3_000 + AGAIN.1);
        assert!(mac.due("Mac").is_empty(), "an old one isn't told again");
    }
}
