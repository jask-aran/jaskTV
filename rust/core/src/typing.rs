//! A TV has a box open to type in: the phone of whoever that TV is on can do it. This tells the app around core which TV, for a
//! notification that opens the phone's keyboard for that box, and takes it back when the box closes or something is typed there.
//!
//! Heard over the home network (lanpeer.rs) or, sealed, through the account server (relay.rs). What the TV says of itself is
//! enough: its profile, and `textEntry` {title, label, secure, field, typed}.
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A TV that waits for text.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub device: String,
    pub name: String,
    /// What is typed in the box, as the TV shows it ("Search films, shows and people").
    pub label: String,
}

/// Nobody left a box open this long to type in it.
pub const LONGEST: Duration = Duration::from_secs(600);

struct Open { profile: String, name: String, field: String, label: String, since: Instant }

#[derive(Default)]
struct State {
    open: HashMap<String, Open>,
    told: Option<Wanted>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static TOLD: OnceLock<Box<dyn Fn(Option<&Wanted>) + Send + Sync>> = OnceLock::new();

/// `tell` hears of a TV that waits for text from the profile this device is on, and None when none does any more. Only a phone asks.
pub fn on_typing(tell: impl Fn(Option<&Wanted>) + Send + Sync + 'static) { let _ = TOLD.set(Box::new(tell)); }

impl State {
    /// What `device` says of itself now.
    fn heard(&mut self, device: &str, p: &Value) {
        let te = &p["textEntry"];
        let who = p["who"]["id"].as_str().unwrap_or("");
        // One from before `typed` was said never says that it's no longer wanted: only its closing does.
        if p["deviceKind"] != "tv" || !te.is_object() || te["typed"] == true || who.is_empty() {
            self.open.remove(device);
            return;
        }
        let text = |v: &Value, most: usize| v.as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(most).collect::<String>();
        let field = text(&te["field"], 60);
        let since = self.open.get(device).filter(|o| o.field == field).map_or_else(Instant::now, |o| o.since);
        self.open.insert(device.into(), Open { profile: who.into(), name: text(&p["name"], 60), field, label: text(&te["label"], 80), since });
    }

    /// The one to tell of, for `profile`: the last box opened. Some when that is something else than was told.
    fn news(&mut self, profile: &str) -> Option<Option<Wanted>> {
        let now = self.open.iter().filter(|(_, o)| o.profile == profile && o.since.elapsed() < LONGEST).max_by_key(|(_, o)| o.since)
            .map(|(id, o)| Wanted { device: id.clone(), name: o.name.clone(), label: o.label.clone() });
        if now == self.told { return None; }
        self.told = now.clone();
        Some(now)
    }
}

fn change(profile: &str, f: impl FnOnce(&mut State)) {
    let Some(tell) = TOLD.get() else { return };
    // Told with the lock held: of two at once, the last one said has to be the last one told.
    let mut held = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let s = held.get_or_insert_with(State::default);
    f(s);
    if let Some(news) = s.news(profile) { tell(news.as_ref()); }
}

pub(crate) fn heard(profile: &str, device: &str, p: &Value) { change(profile, |s| s.heard(device, p)) }

/// `device` can't be reached any more.
pub(crate) fn gone(profile: &str, device: &str) { change(profile, |s| { s.open.remove(device); }) }

/// This device is on `profile` now.
pub(crate) fn on(profile: &str) { change(profile, |_| {}) }

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tv(who: &str, entry: Value) -> Value { json!({ "deviceKind": "tv", "name": "Living room TV", "who": { "id": who, "name": "x" }, "textEntry": entry }) }
    fn entry(typed: bool) -> Value { json!({ "title": "Search", "label": "Search", "secure": false, "field": "search", "typed": typed, "text": "" }) }

    #[test]
    fn a_tvs_box_is_only_told_to_the_profile_it_is_on() {
        let (mut sam, mut alex) = (State::default(), State::default());
        for s in [&mut sam, &mut alex] { s.heard("tv", &tv("sam", entry(false))); }
        let wanted = Wanted { device: "tv".into(), name: "Living room TV".into(), label: "Search".into() };
        assert_eq!((sam.news("sam"), alex.news("main")), (Some(Some(wanted.clone())), None));
        // Said again every few seconds: told once.
        sam.heard("tv", &tv("sam", entry(false)));
        assert_eq!(sam.news("sam"), None);
        // The phone goes over to somebody else, and back.
        assert_eq!((sam.news("main"), sam.news("sam")), (Some(None), Some(Some(wanted))));
        // Typed with the TV's own keys.
        sam.heard("tv", &tv("sam", entry(true)));
        assert_eq!(sam.news("sam"), Some(None));
        // Closed, and another phone's box is no TV's.
        sam.heard("tv", &tv("sam", entry(false)));
        assert!(sam.news("sam").unwrap().is_some());
        sam.heard("tv", &tv("sam", Value::Null));
        assert_eq!(sam.news("sam"), Some(None));
        let mut phone = tv("sam", entry(false));
        phone["deviceKind"] = json!("phone");
        sam.heard("phone", &phone);
        assert_eq!(sam.news("sam"), None);
    }
}
