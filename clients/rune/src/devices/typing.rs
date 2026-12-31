//! Typing for a TV on another device. A remote that is open on the TV has a box as soon as one opens there. Without one the TV's
//! keyboard lists who can be asked, and whoever is picked gets a popup, or on a phone whose app isn't in front a notification
//! (Notices.kt). What core does of it is in rust/core/src/typing.rs, and what it looks like in view/typing.rs.
use super::*;

/// How long the one picked has to say that a person there was asked.
const ANSWERS_WITHIN: f64 = 8.0;
/// How long a search has to find something for the remote to land on.
const FINDS_WITHIN: f64 = 6.0;
/// As long as core takes it (typing.rs `LONGEST`), and as much (`TEXT`).
const LONGEST: f64 = 600.0;
pub(crate) const MOST: usize = 1000;

#[derive(Default)]
pub(crate) struct Typing {
    /// On the TV: who can type for it.
    pub typists: Vec<Typist>,
    /// On the TV: who was picked, for the field that is open.
    pub picked: Option<Picked>,
    /// The field that is open to type in here, what was in it when it opened or when someone was asked, and whether it has been
    /// changed since: then nobody else need do it.
    field: Option<(&'static str, String, bool)>,
    /// A search was sent from another device: the remote goes to the first thing found, until then.
    land: Option<f64>,
    /// In a remote: the box that is open on its device (device, field), and that it was filled in from here.
    open: Option<(String, String)>,
    pub filled: bool,
    pub draft: rune::TextEdit,
    /// What was typed is on its way; Send does nothing until it is answered.
    pub sending: bool,
    /// Someone at a TV picked this device.
    pub asked: Option<AskedHere>,
}

/// A device that can type for this TV.
#[derive(Clone)]
pub(crate) struct Typist {
    pub id: String,
    pub name: String,
    pub glyph: &'static Icon,
    /// Its remote is open on this TV: it has the box already.
    pub holds: bool,
    /// It knows `askText`. An older app only opens its remote.
    asks: bool,
}

pub(crate) struct Picked { pub id: String, ask: String, at: f64, said: bool, pub how: How }

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum How { Asked, NotNow, Silent }

pub(crate) struct AskedHere {
    pub from: String,
    pub name: String,
    pub label: String,
    field: String,
    pub secure: bool,
    ask: String,
    pub edit: rune::TextEdit,
    pub sending: bool,
    pub note: Option<&'static str>,
    until: f64,
}

/// What the other devices are told of this one, but for what plays.
#[derive(Clone, PartialEq)]
pub(super) struct Said { focused: bool, askable: bool, remote_on: Option<String>, entry: Option<Entry> }

#[derive(Clone, PartialEq)]
struct Entry { title: String, label: String, secure: bool, field: &'static str, typed: bool, text: String, asked: Option<String> }

impl Said {
    pub fn put_in(&self, p: &mut Value) {
        p["remote"] = json!(self.focused);
        // What an app from before `askable` looks for. A TV is no keyboard for another.
        p["textRemote"] = json!(!crate::ui::on_tv());
        p["askable"] = json!(self.askable);
        if let Some(on) = &self.remote_on { p["remoteOn"] = json!(on); }
        let Some(e) = &self.entry else { return };
        p["textEntry"] = json!({ "title": e.title, "label": e.label, "secure": e.secure, "field": e.field, "typed": e.typed, "asked": e.asked });
        // Never what a secure field holds.
        if !e.secure { p["textEntry"]["text"] = json!(e.text); }
    }
}

pub(super) fn said(s: &mut State) -> Said {
    let entry = crate::ui::tv_text_entry_presence(s).map(|(title, label, secure, text)| {
        let typed = typed_here(s);
        Entry { title, label, secure, field: s.tv_field_key, typed, text, asked: s.devices.typing.picked.as_ref().map(|p| p.id.clone()) }
    });
    if entry.is_none() { let t = &mut s.devices.typing; (t.field, t.picked) = (None, None); }
    let d = &s.devices;
    let remote_on = d.remote.clone().filter(|_| d.open && d.focused && !crate::ui::on_tv());
    Said { focused: d.focused, askable: askable(s), remote_on, entry }
}

/// Whether someone here can be asked to type for a TV: there is a window to ask in, or a phone may show a notification. A phone that
/// Android has frozen or ended says nothing at all.
fn askable(s: &State) -> bool {
    #[cfg(windows)]
    if crate::tray::asleep() { return false; }
    !crate::ui::on_tv() && !s.small && (s.devices.focused || !crate::notices::phone() || crate::notices::typing_allowed(s))
}

/// Whether something has been typed in the field that is open. A search that comes back with its words was typed already.
fn typed_here(s: &mut State) -> bool {
    let field = s.tv_field_key;
    let text = s.tv_field_text(field).to_string();
    let was = s.devices.typing.field.take().filter(|t| t.0 == field);
    // Another field: whoever was asked was asked for the last one.
    if was.is_none() { s.devices.typing.picked = None; }
    let now = was.map_or_else(|| (field, text.clone(), field == "search" && !text.is_empty()), |(f, first, typed)| { let typed = typed || first != text; (f, first, typed) });
    if now.2 { s.devices.typing.picked = None; }
    let typed = now.2;
    s.devices.typing.field = Some(now);
    typed
}

// ---- on the TV -----------------------------------------------------------------------------------------------------------------

/// Those of the devices in `rows` that can type here: a remote that is open on this TV first, then the ones in this home.
pub(super) fn who_can(rows: &[Value]) -> Vec<Typist> {
    let mut all: Vec<(bool, Typist)> = rows.iter().filter(|d| d["kind"] != "tv" && d["receiver"] != true).filter_map(|d| {
        let (p, near) = (&d["presence"], d["near"] == true);
        let asks = p["askable"].is_boolean();
        let can = if asks { p["askable"] == true } else { near && p["textRemote"] == true && p["remote"] == true };
        let name = d["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(crate::t!("Device")).to_string();
        can.then(|| Some((near, Typist { id: d["id"].as_str()?.to_string(), name, glyph: view::glyph_of(d), holds: p["holds"] == true, asks })))?
    }).collect();
    all.sort_by_key(|(near, t)| (!t.holds, !near));
    all.into_iter().map(|(_, t)| t).take(4).collect()
}

pub(crate) fn typists(s: &State) -> &[Typist] { &s.devices.typing.typists }

/// Who was picked, and how that went.
pub(crate) fn pick(s: &State) -> Option<&Picked> { s.devices.typing.picked.as_ref() }

/// Asks `id` to type for the field that is open here.
pub(crate) fn ask(s: &mut State, id: &str) {
    let Some(t) = s.devices.typing.typists.iter().find(|t| t.id == id && !t.holds).cloned() else { return };
    let Some((title, label, secure, text)) = crate::ui::tv_text_entry_presence(s) else { return };
    let field = s.tv_field_key;
    // What was typed before this doesn't take the question back.
    s.devices.typing.field = Some((field, s.tv_field_text(field).to_string(), false));
    let ask = now().to_string();
    s.devices.typing.picked = Some(Picked { id: id.to_string(), ask: ask.clone(), at: s.clock, said: !t.asks, how: How::Asked });
    // It takes the question only for a field that it knows is open and nobody typed in.
    say(s);
    let command = if t.asks {
        let mut c = json!({ "type": "askText", "ask": ask, "field": field, "title": title, "label": label, "secure": secure });
        if !secure { c["text"] = json!(text); }
        c
    } else { json!({ "type": "openRemote" }) };
    send(s, id, command, move |s, _, sent| if !sent { settle(s, &ask, How::Silent); });
}

fn settle(s: &mut State, ask: &str, how: How) {
    if let Some(p) = s.devices.typing.picked.as_mut().filter(|p| p.ask == ask) { (p.how, p.said) = (how, true); }
}

/// `textAsked` from the one that was picked.
pub(super) fn answered(s: &mut State, cmd: &Value) {
    let ask = cmd["ask"].as_str().unwrap_or("");
    if pick(s).is_none_or(|p| cmd["from"].as_str().is_some_and(|f| f != p.id)) { return; }
    settle(s, ask, match cmd["how"].as_str() { Some("asked") => How::Asked, Some("no") => How::NotNow, _ => How::Silent });
}

/// What was typed elsewhere is in the field: goes on as Done does.
pub(super) fn submit(s: &mut State) {
    if s.tv_field_key == "search" {
        s.tv_keyboard_system = false;
        s.devices.typing.land = Some(s.clock + FINDS_WITHIN);
    } else {
        s.close_tv_keyboard();
    }
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) {
    let clock = s.clock;
    if let Some(p) = s.devices.typing.picked.as_mut().filter(|p| !p.said) {
        if clock >= p.at + ANSWERS_WITHIN { (p.how, p.said) = (How::Silent, true); }
    }
    if let Some(until) = s.devices.typing.asked.as_ref().map(|a| a.until) {
        if clock >= until { over(s, None); } else { tx.wake_at_key(WakeKey::new(73), until); }
    }
    let Some(until) = s.devices.typing.land else { return };
    let onto_keys = tx.focused().is_none_or(|k| k.starts_with("kb-") || k.starts_with("tv-kb"));
    if !s.tv_keys || !onto_keys || s.query.text.trim().is_empty() { s.devices.typing.land = None; return; }
    if clock < until && !s.found_all() { return; }
    s.devices.typing.land = None;
    if let Some(first) = crate::ui::first_found(s) { tx.focus_when_shown(first, true); }
}

// ---- in a remote ---------------------------------------------------------------------------------------------------------------

impl Typing {
    /// The remote is closed, or on another device.
    pub fn close_box(&mut self) { (self.open, self.filled, self.sending, self.draft) = (None, false, false, rune::TextEdit::new("")); }
}

/// What the device whose remote is open has open to type in.
fn box_there(s: &State) -> Option<(&str, &Value)> {
    let id = s.devices.remote.as_deref().filter(|_| s.devices.open)?;
    let row = s.devices.rows.iter().flatten().find(|x| x["id"] == id)?;
    Some((id, Some(&row["presence"]["textEntry"]).filter(|t| t.is_object())?))
}

/// A box that has just opened there is ready to type in here, with what it holds. One that closed is gone.
pub(super) fn look_for_box(s: &mut State, tx: &mut Tx) {
    let there = box_there(s).map(|(id, te)| (id.to_string(), te["field"].as_str().unwrap_or("").to_string(), if te["secure"] == true { "" } else { te["text"].as_str().unwrap_or("") }.to_string()));
    let same = match (&s.devices.typing.open, &there) { (Some((d, f)), Some((id, field, _))) => d == id && f == field, (None, None) => true, _ => false };
    if same { return; }
    s.devices.typing.close_box();
    let Some((id, field, text)) = there else { return };
    s.devices.typing.open = Some((id, field));
    s.devices.typing.draft = rune::TextEdit::new(text);
    // A TV that is another's remote keeps its arrows.
    if !crate::ui::on_tv() { tx.focus_when_shown("remote-text-input", true); }
}

/// The remote's Send.
pub(super) fn send_box(s: &mut State) {
    let text = s.devices.typing.draft.text.clone();
    if s.devices.typing.sending || text.is_empty() { return; }
    let Some((id, te)) = box_there(s) else { return };
    let (id, field) = (id.to_string(), te["field"].as_str().filter(|f| !f.is_empty()).map(str::to_owned));
    let generation = s.devices.generation;
    s.devices.typing.sending = true;
    send(s, &id, text_command(text, field.as_deref()), move |s, _, sent| {
        // The answer of a remote that was closed since says nothing of this one.
        if generation != s.devices.generation { return; }
        let t = &mut s.devices.typing;
        t.sending = false;
        if sent { (t.filled, t.draft) = (true, rune::TextEdit::new("")); s.devices.note = None; } else { lost(s); }
    });
}

fn text_command(text: String, field: Option<&str>) -> Value {
    let mut c = json!({ "type": "text", "text": text, "submit": true });
    // Left out for an older TV that doesn't name its fields.
    if let Some(f) = field { c["field"] = json!(f); }
    c
}

/// From a notification: that TV's remote, with the box to type in it ready.
pub(crate) fn type_for(s: &mut State, id: &str, tx: &mut Tx) {
    over(s, None);
    show(s, None);
    s.devices.remote = Some(id.to_string());
    tx.focus_when_shown("remote-text-input", true);
}

// ---- the popup -----------------------------------------------------------------------------------------------------------------

impl Devices {
    pub(crate) fn asked_to_type(&self) -> bool { self.typing.asked.is_some() }
    /// The website's story types in the popup, or without one in the remote's box.
    #[cfg(all(target_arch = "wasm32", feature = "demo"))]
    pub(crate) fn say(&mut self, words: &str) { *self.asked_edit() = rune::TextEdit::new(words); }
    /// It has the keys: the list, a remote or the popup is over the page.
    pub(crate) fn covers(&self) -> bool { self.open || self.asked_to_type() }
    pub(crate) fn asked_edit(&mut self) -> &mut rune::TextEdit {
        // Nothing is typed without a popup.
        if self.typing.asked.is_none() { return &mut self.typing.draft; }
        &mut self.typing.asked.as_mut().unwrap().edit
    }
}

/// Someone at a TV picked this device.
pub(super) fn asked(s: &mut State, tx: &mut Tx, cmd: &Value) {
    if crate::ui::on_tv() { return; }
    let word = |k: &str| cmd[k].as_str().unwrap_or("").to_string();
    let (from, ask, secure) = (word("from"), word("ask"), cmd["secure"] == true);
    if from.is_empty() { return; }
    // A phone whose app isn't in front has a notification for it (notices.rs), and says so itself. The popup waits for the app.
    let seen = crate::notices::in_front() && !s.small;
    // Its remote is open here, with its box.
    let has_box = s.devices.open && s.devices.remote.as_ref() == Some(&from);
    if !has_box {
        let edit = rune::TextEdit::new(if secure { String::new() } else { word("text") });
        s.devices.typing.asked = Some(AskedHere { from: from.clone(), name: word("name"), label: word("label"), field: word("field"), secure, ask: ask.clone(), edit, sending: false, note: None, until: s.clock + LONGEST });
        tx.focus_when_shown("ask-text-input", true);
    }
    if seen { answer_from(&from, &ask, "asked"); }
}

/// Tells the TV that asked whether anyone here was: "asked", "no" (not now) or "cant".
pub(crate) fn answer_from(tv: &str, ask: &str, how: &str) {
    let command = json!({ "type": "textAsked", "ask": ask, "how": how });
    #[cfg(test)]
    note_sent(tv, &command);
    net::post(&format!("/api/devices/{}/command", crate::enc(tv)), command.to_string());
}

/// The question is over: the field closed, was typed in, or another device was picked. `from`: only that TV's.
pub(super) fn over(s: &mut State, from: Option<&str>) {
    if s.devices.typing.asked.as_ref().is_some_and(|a| from.is_none_or(|f| f == a.from)) { s.devices.typing.asked = None; }
}

/// The popup's Not now, and Back.
pub(super) fn not_now(s: &mut State) {
    let Some(a) = s.devices.typing.asked.take() else { return };
    answer_from(&a.from, &a.ask, "no");
    done(&a.from);
}

/// The popup's Send.
pub(super) fn send_asked(s: &mut State) {
    let Some(a) = s.devices.typing.asked.as_mut().filter(|a| !a.sending && !a.edit.text.is_empty()) else { return };
    (a.sending, a.note) = (true, None);
    let (from, ask, command) = (a.from.clone(), a.ask.clone(), text_command(a.edit.text.clone(), Some(&a.field)));
    send(s, &from.clone(), command, move |s, _, sent| {
        let Some(a) = s.devices.typing.asked.as_mut().filter(|a| a.ask == ask) else { return };
        if !sent { (a.sending, a.note) = (false, Some(crate::t!("The TV couldn’t be reached. Try again."))); return; }
        s.devices.typing.asked = None;
        done(&from);
    });
}

fn done(tv: &str) {
    #[cfg(not(target_arch = "wasm32"))]
    jasktv_core::typing::done(tv);
    #[cfg(target_arch = "wasm32")]
    let _ = tv;
}

#[cfg(test)]
thread_local! {
    static TESTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SENT: std::cell::RefCell<Vec<(String, Value)>> = const { std::cell::RefCell::new(Vec::new()) };
}
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) fn testing() -> bool { TESTING.get() }
#[cfg(all(not(test), not(any(engine, target_arch = "wasm32"))))]
pub(super) fn testing() -> bool { false }
#[cfg(test)]
pub(super) fn pretend() { TESTING.set(true); }
#[cfg(test)]
pub(super) fn note_sent(id: &str, command: &Value) { SENT.with_borrow_mut(|s| s.push((id.to_string(), command.clone()))); }
#[cfg(test)]
pub(super) fn take_sent() -> Vec<(String, Value)> { SENT.with_borrow_mut(std::mem::take) }

#[cfg(test)]
#[path = "typing_tests.rs"]
mod tests;
