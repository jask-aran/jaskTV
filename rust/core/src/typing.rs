//! A TV has a box open to type in, and someone there picked this device to do it: the app around core is told, for a popup or a
//! notification, and told again when it's over: the box closed, something was typed on the TV, or another device was picked.
//!
//! What a TV says of its box is its presence's `textEntry` {title, label, secure, field, typed, asked}, over the home network
//! (lanpeer.rs) or, sealed, through the account server (relay.rs). That alone asks nobody. The one picked gets `askText`
//! {ask, field, title, label, secure, name, text}, which counts only for a box this device knows is open, and says back with
//! `textAsked` {ask, how} whether a person was asked.
//!
//! A phone whose app Android has ended or frozen hears none of this. Waking one takes a push message from the account server
//! (Firebase), which there isn't: it would carry only this TV's id and that it asks, be sent where [`send`] finds nobody, and
//! start core on the phone, which then hears of the box as any other does.
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A TV that waits for text from this device.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub device: String,
    pub name: String,
    /// What is typed in the box, as the TV shows it ("Search films, shows and people").
    pub label: String,
    pub field: String,
    /// What's typed isn't to be shown.
    pub secure: bool,
    /// What is in it already. Nothing of a secure one.
    pub text: String,
    /// The TV's name for this one question.
    pub ask: String,
}

impl Wanted {
    /// As the app gets it, among the commands of other devices.
    fn command(&self) -> Value {
        json!({ "type": "askText", "from": self.device, "name": self.name, "label": self.label, "field": self.field, "secure": self.secure, "text": self.text, "ask": self.ask })
    }
}

/// Nobody left a box open this long to type in it.
pub const LONGEST: Duration = Duration::from_secs(600);

/// The longest text a box takes from another device.
pub(crate) const TEXT: usize = 1000;

pub(crate) fn fits(text: &Value) -> bool { text.as_str().is_some_and(|t| t.chars().count() <= TEXT) }

fn clip(v: &Value, most: usize) -> String { v.as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(most).collect() }

struct Open { name: String, field: String, label: String, secure: bool, typed: bool, asked: Option<String> }

struct Ask { device: String, field: String, secure: bool, text: String, id: String, at: Instant }

#[derive(Default)]
struct State {
    open: HashMap<String, Open>,
    ask: Option<Ask>,
    told: Option<Wanted>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static TOLD: OnceLock<Box<dyn Fn(Option<&Wanted>) + Send + Sync>> = OnceLock::new();

/// `tell` hears of a TV that waits for text from this device, and None when none does any more: for a phone's notifications,
/// which are there without the app. The app itself hears of it as a command, `askText` and `askOver`.
pub fn on_typing(tell: impl Fn(Option<&Wanted>) + Send + Sync + 'static) { let _ = TOLD.set(Box::new(tell)); }

impl State {
    /// What `device` says of itself now, to the device `me`. True when a box opened or closed there.
    fn heard(&mut self, me: &str, device: &str, p: &Value) -> bool {
        let te = &p["textEntry"];
        if p["deviceKind"] != "tv" || !te.is_object() {
            let was = self.open.remove(device).is_some();
            if was && self.ask.as_ref().is_some_and(|a| a.device == device) { self.ask = None; }
            return was;
        }
        let new = Open { name: clip(&p["name"], 60), field: clip(&te["field"], 60), label: clip(&te["label"], 80), secure: te["secure"] == true, typed: te["typed"] == true,
            asked: te["asked"].as_str().filter(|a| *a != me).map(str::to_string) };
        let field = new.field.clone();
        self.open.insert(device.into(), new).is_none_or(|was| was.field != field)
    }

    /// Someone at `device` picked this one. False when it has no such box open, as far as is known here.
    fn asked(&mut self, device: &str, c: &Value) -> bool {
        let Some(open) = self.open.get(device).filter(|o| !o.field.is_empty() && c["field"] == o.field.as_str()) else { return false };
        let secure = open.secure || c["secure"] == true;
        self.ask = Some(Ask { device: device.into(), field: open.field.clone(), secure, text: if secure { String::new() } else { clip(&c["text"], TEXT) }, id: clip(&c["ask"], 40), at: Instant::now() });
        true
    }

    fn wanted(&self) -> Option<Wanted> {
        let a = self.ask.as_ref().filter(|a| a.at.elapsed() < LONGEST)?;
        // A TV that says it asked another one took this question back.
        let o = self.open.get(&a.device).filter(|o| o.field == a.field && !o.typed && o.asked.is_none())?;
        Some(Wanted { device: a.device.clone(), name: o.name.clone(), label: o.label.clone(), field: a.field.clone(), secure: a.secure, text: a.text.clone(), ask: a.id.clone() })
    }

    /// Some when there is something else to tell than was told last.
    fn news(&mut self) -> Option<Option<Wanted>> {
        let now = self.wanted();
        if now == self.told { return None; }
        self.told = now.clone();
        Some(now)
    }
}

fn change<T>(f: impl FnOnce(&mut State) -> T) -> T {
    // Told with the lock held: of two at once, the last one said has to be the last one told.
    let mut held = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let s = held.get_or_insert_with(State::default);
    let was = s.told.as_ref().map(|t| t.device.clone());
    let out = f(s);
    if let Some(news) = s.news() {
        if let Some(tell) = TOLD.get() { tell(news.as_ref()); }
        crate::lanpeer::receive(news.map_or_else(|| json!({ "type": "askOver", "from": was }), |w| w.command()));
    }
    out
}

pub(crate) fn heard(me: &str, device: &str, p: &Value) {
    // A remote that is open on it here has its box at once, not at the next look.
    if change(|s| s.heard(me, device, p)) { crate::lanpeer::receive(json!({ "type": "box" })); }
}

/// `device` can't be reached any more.
pub(crate) fn gone(device: &str) { heard("", device, &Value::Null) }

/// `askText` from `device`, which is on the account.
pub(crate) fn asked(device: &str, c: &Value) -> bool { change(|s| s.asked(device, c)) }

/// This device is done with what `device` asked: it was answered here, or whoever is here won't.
pub fn done(device: &str) { change(|s| if s.ask.as_ref().is_some_and(|a| a.device == device) { s.ask = None; }) }

/// `askText` as it leaves this device, called `name`: nothing of a box that hides what's in it.
fn outgoing(c: &Value, name: &str) -> Value {
    let secure = c["secure"] == true;
    let mut out = json!({ "type": "askText", "ask": clip(&c["ask"], 40), "field": clip(&c["field"], 60), "title": clip(&c["title"], 80), "label": clip(&c["label"], 80), "secure": secure, "name": clip(&json!(name), 60) });
    if !secure { out["text"] = json!(clip(&c["text"], TEXT)); }
    out
}

/// Sends `device` a command, over the home network. What is typed for a TV's box, and who is asked to, goes over the account server
/// too, sealed: nothing else does but a stop (relay.rs). False: it can't be reached.
pub(crate) fn send(core: &crate::Core, device: &str, c: &Value) -> bool {
    match c["type"].as_str() {
        Some("text") => fits(&c["text"]) && (core.lan.command(device, c.clone()) || crate::relay::send_text(core, device, c)),
        Some("askText") => { let c = outgoing(c, &core.link.name()); core.lan.command(device, c.clone()) || crate::relay::send_ask(core, device, &c) }
        Some("textAsked") => { let c = json!({ "type": "textAsked", "ask": clip(&c["ask"], 40), "how": clip(&c["how"], 12) }); core.lan.command(device, c.clone()) || crate::relay::send_answer(core, device, &c) }
        _ => core.lan.command(device, c.clone()),
    }
}

/// What was typed in a notification, for the box it was asked for. None: that box isn't open any more. Some(false): the TV can't be
/// reached. The app needn't be open.
pub fn reply(device: &str, field: &str, text: &str) -> Option<bool> {
    let open = change(|s| s.wanted().is_some_and(|w| w.device == device && w.field == field));
    if !open { return None; }
    let Some(core) = crate::share::core() else { return Some(false) };
    let sent = send(&core, device, &json!({ "type": "text", "text": text, "field": field, "submit": true }));
    if sent { done(device); }
    Some(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tv(entry: Value) -> Value { json!({ "deviceKind": "tv", "name": "Living room TV", "who": { "id": "sam", "name": "x" }, "textEntry": entry }) }
    fn entry(typed: bool) -> Value { json!({ "title": "Search", "label": "Search", "secure": false, "field": "search", "typed": typed, "text": "" }) }
    fn ask(field: &str) -> Value { json!({ "type": "askText", "ask": "1", "field": field, "label": "Search", "secure": false, "text": "du" }) }

    #[test]
    fn only_the_device_that_was_picked_is_asked() {
        let mut phone = State::default();
        assert!(!phone.asked("tv", &ask("search")), "no box is known to be open there");
        assert!(phone.heard("phone", "tv", &tv(entry(false))), "opened");
        assert!(!phone.heard("phone", "tv", &tv(entry(false))), "said again every few seconds");
        assert_eq!(phone.news(), None, "an open box asks nobody by itself");
        assert!(phone.asked("tv", &ask("search")));
        let w = phone.news().unwrap().unwrap();
        assert_eq!((w.device.as_str(), w.name.as_str(), w.field.as_str(), w.text.as_str()), ("tv", "Living room TV", "search", "du"));
        assert_eq!(phone.news(), None, "told once");
        // Typed with the TV's own keys, then this one is picked again.
        phone.heard("phone", "tv", &tv(entry(true)));
        assert_eq!(phone.news(), Some(None));
        phone.heard("phone", "tv", &tv(entry(false)));
        assert!(phone.news().unwrap().is_some());
        // Another device was picked instead.
        let mut other = entry(false);
        other["asked"] = json!("tablet");
        phone.heard("phone", "tv", &tv(other.clone()));
        assert_eq!(phone.news(), Some(None));
        other["asked"] = json!("phone");
        phone.heard("phone", "tv", &tv(other));
        assert!(phone.news().unwrap().is_some());
        // Closed: the same box opened later asks nobody.
        assert!(phone.heard("phone", "tv", &tv(Value::Null)));
        assert_eq!(phone.news(), Some(None));
        phone.heard("phone", "tv", &tv(entry(false)));
        assert_eq!(phone.news(), None);
    }

    #[test]
    fn a_question_is_for_the_box_that_is_open() {
        let mut s = State::default();
        s.heard("phone", "tv", &tv(entry(false)));
        assert!(!s.asked("tv", &ask("pl-url")) && !s.asked("tablet", &ask("search")) && s.news().is_none());
        assert!(s.asked("tv", &ask("search")) && s.news().unwrap().is_some());
        let mut next = entry(false);
        next["field"] = json!("pl-url");
        assert!(s.heard("phone", "tv", &tv(next)), "another box");
        assert_eq!(s.news(), Some(None));
        // Only a TV has one.
        let mut phone = tv(entry(false));
        phone["deviceKind"] = json!("phone");
        s.heard("phone", "x", &phone);
        assert!(!s.asked("x", &ask("search")));
    }

    #[test]
    fn a_question_is_over_after_ten_minutes_and_when_done_with() {
        let mut s = State::default();
        s.heard("phone", "tv", &tv(entry(false)));
        s.asked("tv", &ask("search"));
        assert!(s.news().unwrap().is_some());
        if let Some(long_ago) = Instant::now().checked_sub(LONGEST) {
            s.ask.as_mut().unwrap().at = long_ago;
            assert_eq!(s.news(), Some(None));
        }
        s.asked("tv", &ask("search"));
        assert!(s.wanted().is_some());
        s.ask = None;
        assert!(s.wanted().is_none());
    }

    #[test]
    fn what_a_secure_box_holds_never_leaves() {
        let mut c = ask("pl-pass");
        (c["secure"], c["text"]) = (json!(true), json!("hunter2"));
        assert!(!outgoing(&c, "TV").to_string().contains("hunter2"));
        // One that sends it all the same isn't believed.
        let mut s = State::default();
        let mut te = entry(false);
        (te["field"], te["secure"], c["secure"]) = (json!("pl-pass"), json!(true), json!(false));
        s.heard("phone", "tv", &tv(te));
        assert!(s.asked("tv", &c));
        let w = s.wanted().unwrap();
        assert!(w.secure && w.text.is_empty());
        assert!(!fits(&json!("x".repeat(TEXT + 1))) && fits(&json!("é".repeat(TEXT))) && !fits(&Value::Null));
    }
}
