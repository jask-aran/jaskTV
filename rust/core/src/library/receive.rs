//! The media server's side of a copy sent by another of the account's devices (send.rs). It is written beside where it will
//! be, under a name no player or scan takes for a movie, and gets its own name only when it was read back whole and right.
//!
//!  - POST /api/receive {origin, from, size, ext, title, …}: `id`, and how much of it is here already (`have`)
//!  - POST /api/receive/<id>?at=<byte>: the next part. 409 with `have` when it doesn't start where this one ends
//!  - POST /api/receive/<id>/words?name=.en.srt: a subtitle file
//!  - POST /api/receive/<id>/end?sha256=…&size=…: `checking` until it is `done`, or `error`
use super::{filing, now_ms, said, send, Item, Library, SPARE};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::Arc;

/// One subtitle file, at most.
pub(super) const WORDS_MOST: usize = super::RECEIVE_MOST as usize - 1;

/// Those being read back, and what was wrong with the ones that weren't right.
#[derive(Default)]
pub(super) struct Checks { reading: HashSet<String>, wrong: HashMap<String, String> }

type Answer = (u16, Value);
fn no(code: u16, e: &str) -> Answer { (code, json!({ "error": e })) }

impl Library {
    /// `rest`: the path after /api/receive.
    pub(crate) fn receive(self: &Arc<Self>, rest: &[&str], query: &HashMap<String, String>, body: &[u8]) -> Answer {
        let get = |k: &str| query.get(k).map_or("", String::as_str);
        match rest {
            [] => serde_json::from_slice(body).map_or(no(400, "Nothing to receive."), |v| self.begin(&v)),
            [id] => match get("at").parse() { Ok(at) => self.part(id, at, body), Err(_) => no(400, "From where?") },
            [id, "words"] => self.words(id, get("name"), body),
            [id, "end"] => self.end(id, get("sha256"), get("size").parse().unwrap_or(0)),
            _ => no(404, "Not found."),
        }
    }

    fn begin(&self, v: &Value) -> Answer {
        let text = |k: &str, most: usize| v[k].as_str().map(|t| t.trim().chars().take(most).collect::<String>()).filter(|t| !t.is_empty());
        let (Some(origin), Some(title), Some(size)) = (text("origin", 200), text("title", 300), v["size"].as_u64().filter(|s| *s > 0)) else { return no(400, "Nothing to receive.") };
        let Some(ext) = text("ext", 8).map(|e| e.to_ascii_lowercase()).filter(|e| filing::VIDEO.contains(&e.as_str())) else { return no(400, "That isn’t a video file.") };
        let root = self.folder();
        if !root.is_dir() { return no(507, "The server can’t reach its downloads folder."); }
        let free = super::free_bytes(&root);
        let mut items = self.items.lock().unwrap();
        if let Some(at) = items.iter().position(|i| i.origin.as_ref() == Some(&origin)) {
            let i = &items[at];
            if i.state == "done" && i.size == size && self.place(i).is_file() { return (200, json!({ "id": i.id, "done": true })); }
            let have = std::fs::metadata(filing::part_of(&self.place(i))).map(|m| m.len()).ok().filter(|h| *h <= size);
            if let (true, true, Some(have)) = (i.state == "incoming", i.size == size, have) {
                if free.is_some_and(|f| f < SPARE + (size - have)) { return no(507, "There isn’t enough room on the server."); }
                return (200, json!({ "id": i.id, "have": have }));
            }
            // Another file now, or its part is gone: from the start. One that was finished stays, as a file of its own.
            if i.state == "incoming" { let i = items.remove(at); let _ = filing::delete(&self.root_of(&i), &i.file); } else { items[at].origin = None; }
        }
        if free.is_some_and(|f| f < SPARE + size) { return no(507, "There isn’t enough room on the server."); }
        let int = |k: &str| v[k].as_i64();
        let small = |k: &str| int(k).and_then(|n| i32::try_from(n).ok());
        let now = now_ms();
        let mut i = Item {
            id: format!("{:x}", now as u64 ^ (items.len() as u64 + 1).wrapping_mul(0x9e37_79b9)), kind: if v["kind"] == "episode" { "episode" } else { "movie" }.into(), tmdb: int("tmdb"),
            title, year: small("year"), season: small("season"), episode: small("episode"), episode_title: text("episode_title", 300), label: text("label", 200).unwrap_or_default(),
            poster: text("poster", 500).filter(|p| p.starts_with("http")), state: "incoming".into(), from: text("from", 100), origin: Some(origin), size, added: now, updated_at: now, ..Default::default()
        };
        let taken = items.iter().filter(|o| self.root_of(o) == root).map(|o| o.file.to_lowercase()).collect();
        i.file = filing::claim(&root, &i, &ext, &taken);
        i.root = if root == self.dir { String::new() } else { root.to_string_lossy().into_owned() };
        if self.open_part(&i, 0).is_err() { return no(507, "The server can’t write in its downloads folder."); }
        let id = i.id.clone();
        items.push(i);
        self.save(&items);
        (200, json!({ "id": id, "have": 0 }))
    }

    fn incoming(&self, id: &str) -> Option<Item> {
        self.items.lock().unwrap().iter().find(|i| i.id == id && i.state == "incoming").cloned()
    }

    fn part(&self, id: &str, at: u64, body: &[u8]) -> Answer {
        // One at a time: an answer that was given up on may still be written when the next comes.
        let checks = self.receiving.lock().unwrap();
        let Some(i) = self.incoming(id) else { return no(410, "It was stopped on the server.") };
        if checks.reading.contains(id) { return no(400, "It is being checked."); }
        let part = filing::part_of(&self.place(&i));
        let Ok(have) = std::fs::metadata(&part).map(|m| m.len()) else { return no(500, "Its beginning is gone.") };
        if at != have { return (409, json!({ "have": have })); }
        if body.is_empty() || have + body.len() as u64 > i.size { return no(400, "That is more than there is."); }
        let written = self.open_part(&i, have).and_then(|mut f| f.write_all(body).map_err(|e| said(&e).to_string()));
        if let Err(e) = written {
            eprintln!("library: {} from another device: {e}", i.title);
            let _ = self.open_part(&i, have);
            return no(if super::free_bytes(&self.root_of(&i)).is_some_and(|f| f < SPARE.max(16 << 20)) { 507 } else { 500 }, "The server couldn’t write it.");
        }
        let have = have + body.len() as u64;
        self.set(id, |i| {
            let now = now_ms();
            let s = (now - i.updated_at).max(1) as f64 / 1000.0;
            let speed = body.len() as f64 / s;
            let speed = if i.speed == 0 { speed } else { i.speed as f64 * 0.7 + speed * 0.3 };
            i.speed = speed as u64;
            (i.got, i.updated_at) = (have, now);
        });
        (200, json!({ "have": have }))
    }

    fn words(&self, id: &str, name: &str, body: &[u8]) -> Answer {
        let Some(i) = self.incoming(id) else { return no(410, "It was stopped on the server.") };
        if !filing::words(name) || body.len() > WORDS_MOST { return no(400, "That isn’t a subtitle file."); }
        let file = self.place(&i);
        let to = file.with_file_name(format!("{}{name}", file.file_stem().and_then(|s| s.to_str()).unwrap_or("")));
        // One that is there already is someone's own.
        let made = std::fs::OpenOptions::new().create_new(true).write(true).open(to);
        match made.and_then(|mut f| f.write_all(body)) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => no(500, "The server couldn’t write it."),
            _ => (200, json!({ "ok": true })),
        }
    }

    fn end(self: &Arc<Self>, id: &str, sum: &str, size: u64) -> Answer {
        let mut checks = self.receiving.lock().unwrap();
        if checks.reading.contains(id) { return (200, json!({ "checking": true })); }
        if let Some(e) = checks.wrong.remove(id) { return (200, json!({ "error": e })); }
        let Some(i) = self.items.lock().unwrap().iter().find(|i| i.id == id).cloned() else { return no(410, "It was stopped on the server.") };
        if i.state == "done" { return (200, json!({ "done": true })); }
        let have = std::fs::metadata(filing::part_of(&self.place(&i))).map(|m| m.len()).unwrap_or(0);
        if i.state != "incoming" || have != i.size || size != i.size || sum.len() != 64 { return (200, json!({ "error": "The server doesn’t have all of it." })); }
        checks.reading.insert(id.into());
        drop(checks);
        let (lib, id, sum) = (self.clone(), id.to_string(), sum.to_ascii_lowercase());
        std::thread::spawn(move || {
            let wrong = lib.check(i, &sum);
            let mut checks = lib.receiving.lock().unwrap();
            checks.reading.remove(&id);
            if let Some(e) = wrong { checks.wrong.insert(id, e); }
        });
        (200, json!({ "checking": true }))
    }

    /// Reads one back from the disk. Right: it gets its name and is one of the server's. Otherwise what is wrong.
    fn check(&self, mut i: Item, sum: &str) -> Option<String> {
        let part = filing::part_of(&self.place(&i));
        let on = || self.incoming(&i.id).is_some();
        let synced = std::fs::OpenOptions::new().write(true).open(&part).and_then(|f| f.sync_all());
        match synced.and_then(|()| send::sum_of(&part, on)) {
            Ok(Some(s)) if s == sum => {}
            Ok(None) => return Some("It was stopped on the server.".into()),
            Err(e) => return Some(format!("The server can’t read it back: {}", said(&e))),
            Ok(Some(_)) => {
                // It starts again from nothing: which part of it is wrong can't be told.
                let _ = self.open_part(&i, 0);
                self.set(&i.id, |i| i.got = 0);
                return Some("What arrived isn’t the same as what was sent. Try again.".into());
            }
        }
        let size = i.size;
        if let Err(e) = self.finish(&mut i, size) { return Some(e); }
        self.set(&i.id, |i| (i.state, i.error, i.missing) = ("done".into(), None, None));
        self.save(&self.items.lock().unwrap());
        self.invalidate_free();
        eprintln!("library: received {}", i.file);
        if let Some(f) = self.on_done.lock().unwrap().as_ref() { f(); }
        None
    }
}
