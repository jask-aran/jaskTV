//! Add-on catalog rows, debrid keys and imports, the new Settings and import actions' state (`State::ext`). Every
//! request is made only by an action; nothing here runs at startup. Keys and passwords leave their fields when sent,
//! never come back from core, and are kept out of notes. A late answer to an older ask never replaces a newer one.
#![cfg_attr(not(engine), allow(dead_code))]

use crate::model;
use crate::{net, State};
use rune::{AppHandle, TextEdit};
use serde_json::{json, Value};

const UNREACHABLE: &str = "Couldn’t reach the server. Try again.";
const BAD_ADDONS: &str = "Couldn’t read your add-ons. Try again.";
const BAD_DEBRID: &str = "Couldn’t read your debrid services. Try again.";
const BAD_PREVIEW: &str = "The server sent an import preview that couldn’t be read. Try again.";
const BAD_REPORT: &str = "The server sent an import result that couldn’t be read. Try again.";
const TOO_LARGE: &str = "That file is too large.";
const MOST_BYTES: usize = 64 << 20;
const SERVICES: [&str; 3] = ["torbox", "premiumize", "realdebrid"];

/// The form of an import wizard and what core last said of it. Passwords are secure fields and are wiped once sent.
pub struct ImportUi {
    /// "stremio", "iptv", "nuvio" or "tivimate" (the file sources use `import_file`).
    pub source: String,
    pub email: TextEdit,
    pub password: TextEdit,
    pub link: TextEdit,
    pub url: TextEdit,
    pub username: TextEdit,
    pub mac: TextEdit,
    /// Include credentials found in a Nuvio backup or an add-on a Stremio address keys; off unless the person ticks it.
    pub include_secrets: bool,
    /// The profile id to import into; None means the active one.
    pub profile: Option<String>,
    /// Profile name to id map for Nuvio backups (`{"profiles":{"Name":"id"}}`), or null.
    pub targets: Value,
    pub preview: Option<model::ImportPreview>,
    pub report: Option<model::ImportReport>,
    pub note: Option<String>,
    /// The local file's name, only for showing which file the preview or note is about.
    pub file_name: Option<String>,
    pub busy: bool,
    pub applying: bool,
}

impl Default for ImportUi {
    fn default() -> Self {
        ImportUi {
            source: String::new(),
            email: TextEdit::new(""), password: TextEdit::new("").secure(), link: TextEdit::new(""),
            url: TextEdit::new(""), username: TextEdit::new(""), mac: TextEdit::new(""),
            include_secrets: false, profile: None, targets: Value::Null,
            preview: None, report: None, note: None, file_name: None, busy: false, applying: false,
        }
    }
}

impl ImportUi {
    /// The JSON body `/api/import/preview` takes, from the fields as typed. Unused fields stay out.
    pub fn body(&self) -> Value {
        let source = self.source.trim().to_ascii_lowercase();
        let mut body = json!({ "source": source, "includeSecrets": self.include_secrets });
        match source.as_str() {
            "stremio" => {
                body["email"] = json!(self.email.text.trim());
                body["password"] = json!(self.password.text);
            }
            "iptv" => {
                if !self.link.text.trim().is_empty() {
                    body["link"] = json!(self.link.text.trim());
                } else {
                    body["url"] = json!(self.url.text.trim());
                    body["username"] = json!(self.username.text.trim());
                    body["password"] = json!(self.password.text);
                    if !self.mac.text.trim().is_empty() { body["mac"] = json!(self.mac.text.trim()); }
                }
            }
            _ => {}
        }
        if let Some(p) = self.profile.as_deref().map(str::trim).filter(|p| !p.is_empty()) { body["profile"] = json!(p); }
        body
    }

    /// Back to an empty form, wiping every secret and result.
    pub fn reset(&mut self) { *self = ImportUi::default(); }
}

/// The new client state, kept apart from `State`'s older fields. Defaults ask nothing.
pub struct Ext {
    pub debrid: Option<model::DebridStatus>,
    pub debrid_note: Option<String>,
    /// The last status read failed, so the page offers to ask again.
    pub debrid_failed: bool,
    pub debrid_busy: bool,
    /// The service whose key field is open, if any.
    pub debrid_service: Option<String>,
    /// The secure key field; cleared as soon as `set_debrid` takes it.
    pub debrid_key: TextEdit,
    pub import: ImportUi,
    addons_seq: u64,
    addons_pending: u64,
    addons_burst: bool,
    addons_epoch: u64,
    debrid_seq: u64,
    import_seq: u64,
}

impl Default for Ext {
    fn default() -> Self {
        Ext {
            debrid: None, debrid_note: None, debrid_failed: false, debrid_busy: false, debrid_service: None,
            debrid_key: TextEdit::new("").secure(), import: ImportUi::default(),
            addons_seq: 0, addons_pending: 0, addons_burst: false, addons_epoch: 0, debrid_seq: 0, import_seq: 0,
        }
    }
}

impl Ext {
    /// Back to no status and an empty form, keeping every counter and moving each on so an answer asked for
    /// before an account or server changed cannot land on what was asked for after.
    pub(crate) fn reset(&mut self) {
        let (addons_seq, debrid_seq, import_seq) = (self.addons_seq.wrapping_add(1), self.debrid_seq.wrapping_add(1), self.import_seq.wrapping_add(1));
        let addons_epoch = self.addons_epoch.wrapping_add(1);
        *self = Ext { addons_seq, addons_epoch, debrid_seq, import_seq, ..Default::default() };
    }

    /// A profile switch empties the import form and retires any preview or apply still on its way for the old profile.
    pub(crate) fn reset_import(&mut self) {
        self.import = ImportUi::default();
        self.import_seq = self.import_seq.wrapping_add(1);
    }
}

/// A core `{"error":"…"}` answer is a refusal, not a state to keep; a network error is a fixed sentence so no
/// address, token or key from the error string reaches the screen.
fn refusal(r: Result<Value, String>) -> Result<Value, String> {
    match r {
        Ok(v) => match v.get("error") {
            Some(Value::String(e)) if !e.trim().is_empty() => Err(e.trim().to_string()),
            Some(_) => Err("That didn’t work. Try again.".into()),
            None => Ok(v),
        },
        Err(_) => Err(UNREACHABLE.into()),
    }
}

/// Never echo a secret the person just typed, even if something upstream put it in its error.
fn clean_error(message: &str, secrets: &[String]) -> String {
    if secrets.iter().any(|s| !s.is_empty() && message.contains(s.as_str())) { "That didn’t work. Try again.".into() }
    else { message.to_string() }
}

/// Only a well-formed status replaces what is shown: a 200 with an error JSON or nonsense is not a good answer.
fn addons_of(v: &Value) -> Option<model::Addons> {
    let obj = v.as_object()?;
    if !obj.get("addons").is_some_and(Value::is_array) || !obj.get("largestGb").is_some_and(Value::is_u64) { return None; }
    if obj.get("catalogs").is_some_and(|c| !c.is_array()) { return None; }
    serde_json::from_value(v.clone()).ok()
}

fn debrid_of(v: &Value) -> Option<model::DebridStatus> {
    let obj = v.as_object()?;
    let services = obj.get("services")?.as_array()?;
    if services.len() != SERVICES.len() { return None; }
    let active = match obj.get("active")? {
        Value::Null => None,
        Value::String(s) if SERVICES.contains(&s.as_str()) => Some(s.as_str()),
        _ => return None,
    };
    let mut seen = 0u8;
    let mut active_set = false;
    for s in services {
        let name = s.get("service")?.as_str()?;
        let bit = match name { "torbox" => 1, "premiumize" => 2, "realdebrid" => 4, _ => return None };
        if seen & bit != 0 { return None; }
        seen |= bit;
        let set = s.get("set")?.as_bool()?;
        if active == Some(name) { active_set = set; }
    }
    if seen != 7 || active.is_some() && !active_set { return None; }
    serde_json::from_value(v.clone()).ok()
}

fn preview_of(v: &Value) -> Option<model::ImportPreview> {
    let obj = v.as_object()?;
    if v.get("error").is_some() { return None; }
    if !obj.get("plan").is_some_and(Value::is_string) || !obj.get("source").is_some_and(Value::is_string)
        || !obj.get("summary").is_some_and(Value::is_object) || !obj.get("warnings").is_some_and(Value::is_array)
        || !obj.get("samples").is_some_and(Value::is_array) || !obj.get("apply").is_some_and(Value::is_boolean) { return None; }
    let p: model::ImportPreview = serde_json::from_value(v.clone()).ok()?;
    (!p.plan.trim().is_empty()).then_some(p)
}

fn report_of(v: &Value) -> Option<model::ImportReport> {
    let obj = v.as_object()?;
    if v.get("error").is_some() { return None; }
    if !obj.get("added").is_some_and(Value::is_object) || !obj.get("unchanged").is_some_and(Value::is_u64)
        || !obj.get("failed").and_then(Value::as_array).is_some_and(|f| f.iter().all(Value::is_object)) { return None; }
    serde_json::from_value(v.clone()).ok()
}

fn known_service(service: &str) -> Option<&'static str> { SERVICES.iter().copied().find(|s| *s == service) }

/// A refusal for a known `{"error":…}` body, or what went wrong reading the answer.
fn body_error(v: &Value) -> Option<String> {
    v.get("error").and_then(Value::as_str).map(str::trim).filter(|e| !e.is_empty()).map(str::to_string)
}

/// GET JSON from core and hand the `Value` answer to `apply` on the UI thread. Tests intercept this boundary.
fn get_json(handle: &AppHandle<State>, path: &str, apply: impl FnOnce(&mut State, Result<Value, String>) + Send + 'static) {
    #[cfg(test)]
    { let _ = handle; test::push("GET", path.to_string(), Vec::new(), Box::new(apply)); }
    #[cfg(not(test))]
    net::get::<Value>(handle, path, move |s, r, _| apply(s, r));
}

/// POST a JSON body and hand the `Value` answer to `apply`.
fn post_json(handle: &AppHandle<State>, path: &str, body: String, apply: impl FnOnce(&mut State, Result<Value, String>) + Send + 'static) {
    #[cfg(test)]
    { let _ = handle; test::push("POST", path.to_string(), body.into_bytes(), Box::new(apply)); }
    #[cfg(all(not(test), not(target_arch = "wasm32")))]
    post_native(handle.clone(), path.to_string(), "text/plain", body.into_bytes(), 30, apply);
    #[cfg(all(not(test), target_arch = "wasm32"))]
    post_web(handle.clone(), path.to_string(), body.into_bytes(), apply);
}

/// POST raw bytes (the import file route) and hand the JSON answer to `apply`.
fn post_upload(handle: &AppHandle<State>, path: &str, bytes: Vec<u8>, apply: impl FnOnce(&mut State, Result<Value, String>) + Send + 'static) {
    #[cfg(test)]
    { let _ = handle; test::push("POST", path.to_string(), bytes, Box::new(apply)); }
    #[cfg(all(not(test), not(target_arch = "wasm32")))]
    post_native(handle.clone(), path.to_string(), "application/octet-stream", bytes, 120, apply);
    #[cfg(all(not(test), target_arch = "wasm32"))]
    post_web(handle.clone(), path.to_string(), bytes, apply);
}

/// One request to core whatever its HTTP status: a refusal carries its reason in a JSON body even on a 400,
/// which ureq's default status-as-error would throw away. Network failures and unreadable bodies are fixed.
#[cfg(not(target_arch = "wasm32"))]
fn send_native(target: &str, content_type: &str, body: &[u8], timeout: std::time::Duration) -> Result<Value, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout)).http_status_as_error(false).build().into();
    let mut response = agent.post(target).header("Content-Type", content_type).send(body).map_err(|_| UNREACHABLE.to_string())?;
    let bytes = response.body_mut().with_config().limit(8 << 20).read_to_vec().map_err(|_| UNREACHABLE.to_string())?;
    serde_json::from_slice::<Value>(&bytes).map_err(|_| UNREACHABLE.to_string())
}

/// One request on a worker thread, with the whole-request timeout and the answer read whatever the status.
#[cfg(all(not(test), not(target_arch = "wasm32")))]
fn post_native(handle: AppHandle<State>, path: String, content_type: &'static str, bytes: Vec<u8>, timeout: u64,
    apply: impl FnOnce(&mut State, Result<Value, String>) + Send + 'static) {
    let target = net::url(&path);
    let spawned = std::thread::Builder::new().name("jasktv-settings".into()).spawn(move || {
        let result = send_native(&target, content_type, &bytes, std::time::Duration::from_secs(timeout));
        handle.update(move |s, _| { s.enter(); apply(s, result); });
    });
    if spawned.is_err() { /* the worker could not start; nothing to answer */ }
}

/// The same in the browser, with `fetch`: read the body before judging the status so a 400's `{"error":…}` arrives.
#[cfg(all(not(test), target_arch = "wasm32"))]
fn post_web(handle: AppHandle<State>, path: String, bytes: Vec<u8>, apply: impl FnOnce(&mut State, Result<Value, String>) + Send + 'static) {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let target = net::url(&path);
    wasm_bindgen_futures::spawn_local(async move {
        let result: Result<Value, String> = async {
            let window = web_sys::window().ok_or_else(|| UNREACHABLE.to_string())?;
            let init = web_sys::RequestInit::new();
            init.set_method("POST");
            let arr = js_sys::Uint8Array::new_with_length(bytes.len() as u32);
            arr.copy_from(&bytes);
            init.set_body(&wasm_bindgen::JsValue::from(arr));
            let resp: web_sys::Response = JsFuture::from(window.fetch_with_str_and_init(&target, &init)).await
                .map_err(|_| UNREACHABLE.to_string())?.dyn_into().map_err(|_| UNREACHABLE.to_string())?;
            let buf = JsFuture::from(resp.array_buffer().map_err(|_| UNREACHABLE.to_string())?).await
                .map_err(|_| UNREACHABLE.to_string())?;
            serde_json::from_slice::<Value>(&js_sys::Uint8Array::new(&buf).to_vec()).map_err(|_| UNREACHABLE.to_string())
        }.await;
        handle.update(move |s, _| { s.enter(); apply(s, result); });
    });
}

/// Another device (or core here) said account settings changed: refresh only what was named, and the page that
/// shows it if the person is on one. No timer: nothing at all runs until one of these arrives.
pub(crate) fn settings_changed(s: &mut State, clock: f64, what: &str) {
    use crate::Dest;
    match what {
        "addons" => {
            s.load_catalogs();
            if let Some(i) = s.dest.home_index() { s.load_home(i, clock); }
        }
        "debrid" => s.load_debrid(),
        "import" => {
            s.load_catalogs();
            s.load_playlists();
            match s.dest {
                Dest::Home => s.load_library(),
                Dest::Movies | Dest::Shows => {
                    if let Some(i) = s.dest.home_index() { s.load_home(i, clock); }
                    s.load_library();
                }
                Dest::Library => { s.load_library(); s.load_owned(); }
                Dest::Live | Dest::Settings => {}
            }
        }
        _ => {}
    }
}

impl State {
    /// GET /api/addons into `addons`, catalogs included. Only the newest ask may write it.
    pub fn load_catalogs(&mut self) {
        // A read while toggles are in flight could land before them; wait for the settling read.
        if self.ext.addons_pending > 0 { self.ext.addons_burst = true; return; }
        self.ext.addons_seq = self.ext.addons_seq.wrapping_add(1);
        let seq = self.ext.addons_seq;
        get_json(&self.handle, "/api/addons", move |s, r| {
            if s.ext.addons_seq != seq { return; }
            let Ok(v) = r else { return; };
            if body_error(&v).is_some() { return; }
            if let Some(a) = addons_of(&v) { s.addons = Some(a); }
        });
    }

    /// POST /api/addons/rows {"addon","catalog","kind","on"}; the same status comes back and replaces the list.
    pub fn set_addon_row(&mut self, addon: &str, catalog: &str, kind: &str, on: bool) {
        self.addon_note = None;
        self.ext.addons_seq = self.ext.addons_seq.wrapping_add(1);
        let seq = self.ext.addons_seq;
        let epoch = self.ext.addons_epoch;
        if self.ext.addons_pending > 0 { self.ext.addons_burst = true; }
        self.ext.addons_pending += 1;
        let body = json!({ "addon": addon, "catalog": catalog, "kind": kind, "on": on }).to_string();
        post_json(&self.handle, "/api/addons/rows", body, move |s, r| {
            // A reset moved the epoch on: this answer's pending count belongs to a list that is gone.
            if s.ext.addons_epoch != epoch { return; }
            s.ext.addons_pending = s.ext.addons_pending.saturating_sub(1);
            let done = refusal(r);
            match done {
                Ok(v) => match addons_of(&v) {
                    Some(a) if s.ext.addons_seq == seq => { s.addons = Some(a); s.addon_note = None; }
                    Some(_) => {}
                    None if s.ext.addons_seq == seq => s.addon_note = Some(BAD_ADDONS.into()),
                    None => {}
                },
                Err(e) => if s.ext.addons_seq == seq { s.addon_note = Some(clean_error(&e, &[])); },
            }
            // Several toggles in flight can come back in any order: once all are in, one fresh read settles the list.
            if s.ext.addons_pending == 0 && std::mem::take(&mut s.ext.addons_burst) { s.load_catalogs(); }
        });
    }

    /// GET /api/debrid: which service is active and which keys are set. Never a key.
    pub fn load_debrid(&mut self) {
        if self.ext.debrid_busy { return; }
        self.ext.debrid_note = None;
        self.ext.debrid_failed = false;
        self.ext.debrid_seq = self.ext.debrid_seq.wrapping_add(1);
        let seq = self.ext.debrid_seq;
        get_json(&self.handle, "/api/debrid", move |s, r| {
            if s.ext.debrid_seq != seq { return; }
            match refusal(r) {
                Ok(v) => match debrid_of(&v) {
                    Some(st) => { s.ext.debrid = Some(st); s.ext.debrid_note = None; s.ext.debrid_failed = false; }
                    None => { s.ext.debrid_note = Some(BAD_DEBRID.into()); s.ext.debrid_failed = true; }
                },
                Err(e) => { s.ext.debrid_note = Some(clean_error(&e, &[])); s.ext.debrid_failed = true; }
            }
        });
    }

    /// POST /api/debrid/set {"service","key"}. The typed key is wiped as soon as it is taken; an error never repeats it.
    pub fn set_debrid(&mut self, service: &str, key: &str) {
        if self.ext.debrid_busy { return; }
        self.ext.debrid_failed = false;
        self.ext.debrid_key = TextEdit::new("").secure();
        self.ext.debrid_service = None;
        let secret = key.trim().to_string();
        let service = service.trim().to_ascii_lowercase();
        let Some(service) = known_service(&service) else {
            self.ext.debrid_note = Some("Choose TorBox, Premiumize or Real-Debrid.".into());
            return;
        };
        if secret.is_empty() {
            self.ext.debrid_note = Some("Enter a key.".into());
            return;
        }
        self.ext.debrid_busy = true;
        self.ext.debrid_note = None;
        self.ext.debrid_seq = self.ext.debrid_seq.wrapping_add(1);
        let seq = self.ext.debrid_seq;
        let body = json!({ "service": service, "key": secret.clone() }).to_string();
        post_json(&self.handle, "/api/debrid/set", body, move |s, r| {
            if s.ext.debrid_seq != seq { return; }
            s.ext.debrid_busy = false;
            let done = refusal(r).and_then(|v| debrid_of(&v).ok_or_else(|| BAD_DEBRID.to_string()));
            match done {
                Ok(st) => { s.ext.debrid = Some(st); s.ext.debrid_note = None; }
                Err(e) => s.ext.debrid_note = Some(clean_error(&e, &[secret.clone()])),
            }
        });
    }

    /// POST /api/debrid/remove {"service"}.
    pub fn remove_debrid(&mut self, service: &str) {
        if self.ext.debrid_busy { return; }
        self.ext.debrid_failed = false;
        let service = service.trim().to_ascii_lowercase();
        let Some(service) = known_service(&service) else {
            self.ext.debrid_note = Some("Choose TorBox, Premiumize or Real-Debrid.".into());
            return;
        };
        self.ext.debrid_busy = true;
        self.ext.debrid_note = None;
        self.ext.debrid_seq = self.ext.debrid_seq.wrapping_add(1);
        let seq = self.ext.debrid_seq;
        let body = json!({ "service": service }).to_string();
        post_json(&self.handle, "/api/debrid/remove", body, move |s, r| {
            if s.ext.debrid_seq != seq { return; }
            s.ext.debrid_busy = false;
            let done = refusal(r).and_then(|v| debrid_of(&v).ok_or_else(|| BAD_DEBRID.to_string()));
            match done {
                Ok(st) => { s.ext.debrid = Some(st); s.ext.debrid_note = None; }
                Err(e) => s.ext.debrid_note = Some(clean_error(&e, &[])),
            }
        });
    }

    /// POST /api/import/preview with the body the wizard built. The password field is wiped as soon as it is sent.
    pub fn import_preview(&mut self, body: Value) {
        if self.ext.import.busy { return; }
        let secrets: Vec<String> = ["password"]
            .iter().filter_map(|k| body.get(*k).and_then(Value::as_str).map(str::to_string))
            .chain(std::iter::once(self.ext.import.password.text.clone())).filter(|s| !s.is_empty()).collect();
        self.ext.import.password = TextEdit::new("").secure();
        self.ext.import.preview = None;
        self.ext.import.report = None;
        self.ext.import.note = None;
        self.ext.import.file_name = None;
        self.ext.import.busy = true;
        self.ext.import.applying = false;
        self.ext.import_seq = self.ext.import_seq.wrapping_add(1);
        let seq = self.ext.import_seq;
        let text = body.to_string();
        post_json(&self.handle, "/api/import/preview", text, move |s, r| {
            if s.ext.import_seq != seq { return; }
            s.ext.import.busy = false;
            s.ext.import.applying = false;
            match refusal(r) {
                Ok(v) => match preview_of(&v) {
                    Some(p) => { s.ext.import.preview = Some(p); s.ext.import.note = None; }
                    None => s.ext.import.note = Some(BAD_PREVIEW.into()),
                },
                Err(e) => s.ext.import.note = Some(clean_error(&e, &secrets)),
            }
        });
    }

    /// POST /api/import/file?source=…: raw backup bytes, previewed by core. The local name is only kept to show.
    pub fn import_file(&mut self, source: &str, name: &str, bytes: Vec<u8>) {
        if self.ext.import.busy { return; }
        self.ext.import.preview = None;
        self.ext.import.report = None;
        self.ext.import.note = None;
        self.ext.import.file_name = Some(name.to_string());
        self.ext.import.applying = false;
        if bytes.len() > MOST_BYTES {
            self.ext.import.note = Some(TOO_LARGE.into());
            return;
        }
        let mut path = format!("/api/import/file?source={}&includeSecrets={}", crate::enc(source.trim()),
            if self.ext.import.include_secrets { 1 } else { 0 });
        if !self.ext.import.targets.is_null() {
            path.push_str(&format!("&targets={}", crate::enc(&self.ext.import.targets.to_string())));
        }
        self.ext.import.busy = true;
        self.ext.import_seq = self.ext.import_seq.wrapping_add(1);
        let seq = self.ext.import_seq;
        post_upload(&self.handle, &path, bytes, move |s, r| {
            if s.ext.import_seq != seq { return; }
            s.ext.import.busy = false;
            s.ext.import.applying = false;
            match refusal(r) {
                Ok(v) => match preview_of(&v) {
                    Some(p) => { s.ext.import.preview = Some(p); s.ext.import.note = None; }
                    None => s.ext.import.note = Some(BAD_PREVIEW.into()),
                },
                Err(e) => s.ext.import.note = Some(clean_error(&e, &[])),
            }
        });
    }

    /// POST /api/import/apply {"plan"}: adds only what is still missing; the plan stays for a retry of failed rows.
    pub fn import_apply(&mut self, plan: &str) {
        if self.ext.import.busy { return; }
        let plan = plan.trim();
        if plan.is_empty() {
            self.ext.import.note = Some("Preview the import first.".into());
            return;
        }
        self.ext.import.report = None;
        self.ext.import.note = None;
        self.ext.import.busy = true;
        self.ext.import.applying = true;
        self.ext.import_seq = self.ext.import_seq.wrapping_add(1);
        let seq = self.ext.import_seq;
        let body = json!({ "plan": plan }).to_string();
        post_json(&self.handle, "/api/import/apply", body, move |s, r| {
            if s.ext.import_seq != seq { return; }
            s.ext.import.busy = false;
            s.ext.import.applying = false;
            match refusal(r) {
                Ok(v) => match report_of(&v) {
                    Some(rep) => { s.ext.import.report = Some(rep); s.ext.import.note = None; }
                    None => s.ext.import.note = Some(BAD_REPORT.into()),
                },
                Err(e) => s.ext.import.note = Some(clean_error(&e, &[])),
            }
        });
    }

    /// POST /api/import/cancel {"plan"}: discards the pending plan, or just the local preview when none is given.
    pub fn import_cancel(&mut self, plan: &str) {
        if self.ext.import.busy { return; }
        let plan = plan.trim();
        if plan.is_empty() {
            self.ext.import.preview = None;
            self.ext.import.report = None;
            self.ext.import.file_name = None;
            self.ext.import.note = None;
            return;
        }
        self.ext.import.note = None;
        self.ext.import.busy = true;
        self.ext.import.applying = false;
        self.ext.import_seq = self.ext.import_seq.wrapping_add(1);
        let seq = self.ext.import_seq;
        let body = json!({ "plan": plan }).to_string();
        post_json(&self.handle, "/api/import/cancel", body, move |s, r| {
            if s.ext.import_seq != seq { return; }
            s.ext.import.busy = false;
            s.ext.import.applying = false;
            match refusal(r) {
                Ok(v) if v.get("ok").and_then(Value::as_bool) == Some(true) => {
                    s.ext.import.preview = None;
                    s.ext.import.report = None;
                    s.ext.import.file_name = None;
                    s.ext.import.note = None;
                }
                Ok(_) => s.ext.import.note = Some("That didn’t work. Try again.".into()),
                Err(e) => s.ext.import.note = Some(clean_error(&e, &[])),
            }
        });
    }
}

#[cfg(test)]
pub(crate) mod test {
    use super::*;
    use std::cell::RefCell;

    /// One request a client method made, and the closure its answer is handed to.
    pub(crate) struct Sent {
        pub method: &'static str,
        pub path: String,
        pub body: Vec<u8>,
        apply: Option<Box<dyn FnOnce(&mut State, Result<Value, String>)>>,
    }

    impl Sent {
        pub fn json(&self) -> Value { serde_json::from_slice(&self.body).expect("a JSON body") }
        pub fn answer(mut self, s: &mut State, result: Result<Value, String>) {
            if let Some(f) = self.apply.take() { f(s, result); }
        }
    }

    thread_local! {
        static SENT: RefCell<Vec<Sent>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn push(method: &'static str, path: String, body: Vec<u8>, apply: Box<dyn FnOnce(&mut State, Result<Value, String>)>) {
        SENT.with(|q| q.borrow_mut().push(Sent { method, path, body, apply: Some(apply) }));
    }

    /// Everything asked since the last call, in order.
    pub(crate) fn take() -> Vec<Sent> { SENT.with(|q| std::mem::take(&mut *q.borrow_mut())) }
    pub(crate) fn clear() { SENT.with(|q| q.borrow_mut().clear()); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec};

    fn state() -> State {
        let app = App::new(AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true)
    }

    fn addons_json(catalogs: Value) -> Value {
        json!({ "addons": [{ "id": "a", "name": "Lists", "host": "lists.example" }], "largestGb": 0, "catalogs": catalogs })
    }

    fn debrid_json(active: Option<&str>) -> Value {
        let set = |s: &str| active == Some(s);
        json!({ "active": active, "services": [
            { "service": "torbox", "set": set("torbox") },
            { "service": "premiumize", "set": set("premiumize") },
            { "service": "realdebrid", "set": set("realdebrid") },
        ] })
    }

    fn preview_json(plan: &str) -> Value {
        json!({ "plan": plan, "source": "stremio", "expires": 1700000000000i64,
            "summary": { "addons": 1, "playlists": 0, "saved": 0, "watched": 0, "progress": 0, "secrets": 0, "skipped": 0 },
            "warnings": [], "samples": [{ "what": "addon", "name": "lists.example" }], "apply": true })
    }

    #[test]
    fn actions_post_the_documented_json_and_keep_the_answers() {
        crate::ext::test::clear();
        let mut s = state();
        // Add-on rows: POST {"addon","catalog","kind","on"}, answer is the whole status.
        s.set_addon_row("a", "top", "movie", false);
        let reqs = crate::ext::test::take();
        let req = reqs.into_iter().next().expect("a request");
        assert_eq!((req.method, req.path.as_str()), ("POST", "/api/addons/rows"));
        assert_eq!(req.json(), json!({ "addon": "a", "catalog": "top", "kind": "movie", "on": false }));
        let catalog = json!([{ "addon": "a", "id": "top", "name": "Top", "kind": "movie", "on": false }]);
        req.answer(&mut s, Ok(addons_json(catalog.clone())));
        assert_eq!(s.addons.as_ref().unwrap().catalogs[0].on, false);
        assert_eq!(s.addons.as_ref().unwrap().catalogs[0].id, "top");
        // Two rows can share a catalog id and differ only in kind; each toggle sends its own kind.
        s.set_addon_row("a", "top", "series", true);
        let req = crate::ext::test::take().into_iter().next().expect("series row request");
        assert_eq!(req.json(), json!({ "addon": "a", "catalog": "top", "kind": "series", "on": true }));
        req.answer(&mut s, Ok(addons_json(json!([
            { "addon": "a", "id": "top", "name": "Top", "kind": "movie", "on": false },
            { "addon": "a", "id": "top", "name": "Top shows", "kind": "series", "on": true }]))));
        assert_eq!(s.addons.as_ref().unwrap().catalogs.len(), 2);
        assert!(s.addons.as_ref().unwrap().catalogs[1].on);

        // Debrid set and remove.
        s.set_debrid("torbox", "tb-key-1");
        let req = crate::ext::test::take().into_iter().next().expect("set request");
        assert_eq!((req.method, req.path.as_str()), ("POST", "/api/debrid/set"));
        assert_eq!(req.json(), json!({ "service": "torbox", "key": "tb-key-1" }));
        assert!(s.ext.debrid_busy);
        req.answer(&mut s, Ok(debrid_json(Some("torbox"))));
        assert!(!s.ext.debrid_busy);
        assert_eq!(s.ext.debrid.as_ref().unwrap().active.as_deref(), Some("torbox"));
        s.remove_debrid("torbox");
        let req = crate::ext::test::take().into_iter().next().expect("remove request");
        assert_eq!((req.method, req.path.as_str()), ("POST", "/api/debrid/remove"));
        assert_eq!(req.json(), json!({ "service": "torbox" }));
        req.answer(&mut s, Ok(debrid_json(None)));
        assert_eq!(s.ext.debrid.as_ref().unwrap().active, None);

        // Import preview, file upload, apply and cancel.
        let body = json!({ "source": "stremio", "email": "sam@example.invalid", "password": "pw", "includeSecrets": false });
        s.import_preview(body.clone());
        let req = crate::ext::test::take().into_iter().next().expect("preview request");
        assert_eq!((req.method, req.path.as_str()), ("POST", "/api/import/preview"));
        assert_eq!(req.json(), body);
        req.answer(&mut s, Ok(preview_json("p1")));
        assert_eq!(s.ext.import.preview.as_ref().unwrap().plan, "p1");

        s.import_file("nuvio", "backup.json", b"{\"format\":\"nuvio-backup\"}".to_vec());
        let req = crate::ext::test::take().into_iter().next().expect("file request");
        assert_eq!((req.method, req.path.as_str()), ("POST", "/api/import/file?source=nuvio&includeSecrets=0"));
        assert_eq!(req.body, b"{\"format\":\"nuvio-backup\"}".to_vec());
        assert_eq!(s.ext.import.file_name.as_deref(), Some("backup.json"));
        req.answer(&mut s, Ok(preview_json("p2")));
        assert_eq!(s.ext.import.preview.as_ref().unwrap().plan, "p2");

        s.import_apply("p2");
        let req = crate::ext::test::take().into_iter().next().expect("apply request");
        assert_eq!((req.method, req.path.as_str()), ("POST", "/api/import/apply"));
        assert_eq!(req.json(), json!({ "plan": "p2" }));
        assert!(s.ext.import.applying);
        let report = json!({ "added": { "addons": 1, "playlists": 0, "saved": 0, "watched": 0, "progress": 0, "secrets": 0, "skipped": 0 },
            "unchanged": 2, "failed": [{ "what": "addon", "name": "x", "why": "broken" }] });
        req.answer(&mut s, Ok(report.clone()));
        assert!(!s.ext.import.applying && !s.ext.import.busy);
        assert_eq!(s.ext.import.report, Some(serde_json::from_value(report).unwrap()));
        assert!(s.ext.import.preview.is_some(), "the plan stays for Retry failed");

        s.import_cancel("p2");
        let req = crate::ext::test::take().into_iter().next().expect("cancel request");
        assert_eq!((req.method, req.path.as_str()), ("POST", "/api/import/cancel"));
        assert_eq!(req.json(), json!({ "plan": "p2" }));
        req.answer(&mut s, Ok(json!({ "ok": true })));
        assert!(s.ext.import.preview.is_none() && s.ext.import.report.is_none() && !s.ext.import.busy);
    }

    #[test]
    fn paths_carry_no_unencoded_arguments_and_loads_ask_their_route() {
        crate::ext::test::clear();
        let mut s = state();
        s.load_catalogs();
        s.load_debrid();
        let reqs = crate::ext::test::take();
        assert_eq!(reqs.len(), 2);
        assert_eq!((reqs[0].method, reqs[0].path.as_str()), ("GET", "/api/addons"));
        assert_eq!((reqs[1].method, reqs[1].path.as_str()), ("GET", "/api/debrid"));
        // File targets and source are query values: a name with & or ? must not inject another parameter.
        s.ext.import.include_secrets = true;
        s.ext.import.targets = json!({ "profiles": { "A&B": "id?x=1" } });
        s.import_file("nuvio", "b.json", vec![1, 2, 3]);
        let req = crate::ext::test::take().into_iter().next().expect("upload");
        assert!(req.path.starts_with("/api/import/file?source=nuvio&includeSecrets=1&targets="));
        assert!(!req.path.contains("A&B") && !req.path.contains("id?x=1"), "{}", req.path);
        let encoded = crate::enc(&s.ext.import.targets.to_string());
        assert_eq!(req.path, format!("/api/import/file?source=nuvio&includeSecrets=1&targets={encoded}"));
        assert_eq!(req.body, vec![1, 2, 3]);
    }

    #[test]
    fn secrets_leave_their_fields_and_never_return_in_a_note() {
        crate::ext::test::clear();
        let mut s = state();
        s.ext.debrid = debrid_of(&debrid_json(Some("premiumize")));
        s.ext.debrid_key = TextEdit::new("tb-secret-key").secure();
        s.ext.debrid_service = Some("torbox".into());
        s.set_debrid("torbox", "tb-secret-key");
        assert!(s.ext.debrid_key.text.is_empty() && s.ext.debrid_service.is_none());
        let req = crate::ext::test::take().into_iter().next().expect("set request");
        assert!(String::from_utf8_lossy(&req.body).contains("tb-secret-key"));
        req.answer(&mut s, Ok(json!({ "error": "TorBox refused tb-secret-key" })));
        let note = s.ext.debrid_note.as_deref().expect("a note");
        assert!(!note.contains("tb-secret-key"), "{note}");
        // A failed set keeps the previous status and frees the controls for another try.
        assert_eq!(s.ext.debrid.as_ref().unwrap().active.as_deref(), Some("premiumize"));
        assert!(!s.ext.debrid_busy);

        s.ext.import.password = TextEdit::new("my-password").secure();
        let body = json!({ "source": "stremio", "email": "sam@example.invalid", "password": "my-password", "includeSecrets": false });
        s.import_preview(body);
        assert!(s.ext.import.password.text.is_empty());
        let req = crate::ext::test::take().into_iter().next().expect("preview request");
        req.answer(&mut s, Ok(json!({ "error": "Stremio said my-password is wrong" })));
        let note = s.ext.import.note.as_deref().expect("a note");
        assert!(!note.contains("my-password"), "{note}");
    }

    #[test]
    fn errors_show_once_and_a_stale_answer_changes_nothing() {
        crate::ext::test::clear();
        let mut s = state();
        // Two row toggles in flight: the older failure arriving last must not put its error back.
        s.set_addon_row("a", "top", "movie", true);
        s.set_addon_row("a", "new", "series", false);
        let reqs = crate::ext::test::take();
        assert_eq!(reqs.len(), 2);
        let mut it = reqs.into_iter();
        let first = it.next().unwrap();
        let second = it.next().unwrap();
        second.answer(&mut s, Ok(addons_json(json!([{ "addon": "a", "id": "new", "name": "New", "kind": "series", "on": false }]))));
        first.answer(&mut s, Ok(json!({ "error": "old failure" })));
        assert_eq!(s.addon_note, None);
        assert_eq!(s.addons.as_ref().unwrap().catalogs.len(), 1);
        // The burst's settling read was asked; its answer is a good status, not an error.
        let rest = crate::ext::test::take();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].path, "/api/addons");
        rest.into_iter().next().unwrap().answer(&mut s, Ok(addons_json(json!([{ "addon": "a", "id": "new", "name": "New", "kind": "series", "on": false }]))));

        // An ordinary failure is shown, then gone as soon as the next action starts.
        s.set_addon_row("a", "new", "series", true);
        let req = crate::ext::test::take().into_iter().next().expect("row request");
        req.answer(&mut s, Ok(json!({ "error": "This add-on is gone." })));
        assert_eq!(s.addon_note.as_deref(), Some("This add-on is gone."));
        s.set_addon_row("a", "new", "series", false);
        assert_eq!(s.addon_note, None, "the next action starts with a clean note");
        let req = crate::ext::test::take().into_iter().next().expect("next row request");
        req.answer(&mut s, Ok(addons_json(json!([]))));
        crate::ext::test::clear();
    }

    #[test]
    fn a_malformed_ok_is_not_kept_and_an_older_load_cannot_overwrite_a_newer_one() {
        crate::ext::test::clear();
        let mut s = state();
        s.ext.debrid = debrid_of(&debrid_json(Some("torbox")));
        // A 200 carrying nonsense (or an error object) leaves the last good status and says so once.
        s.load_debrid();
        let req = crate::ext::test::take().into_iter().next().expect("load");
        req.answer(&mut s, Ok(json!({ "active": "torbox", "services": "nonsense" })));
        assert_eq!(s.ext.debrid.as_ref().unwrap().active.as_deref(), Some("torbox"));
        assert!(s.ext.debrid_note.is_some());
        // Two loads; the older answer arriving last is ignored.
        s.load_debrid();
        s.load_debrid();
        let reqs = crate::ext::test::take();
        assert_eq!(reqs.len(), 2);
        let mut it = reqs.into_iter();
        let older = it.next().unwrap();
        let newer = it.next().unwrap();
        newer.answer(&mut s, Ok(debrid_json(Some("premiumize"))));
        older.answer(&mut s, Ok(debrid_json(Some("realdebrid"))));
        assert_eq!(s.ext.debrid.as_ref().unwrap().active.as_deref(), Some("premiumize"));

        // Add-on loads: nonsense is not kept; the newer answer wins.
        s.addons = addons_of(&addons_json(json!([])));
        s.load_catalogs();
        let req = crate::ext::test::take().into_iter().next().unwrap();
        req.answer(&mut s, Ok(json!({ "error": "no" })));
        assert!(s.addons.is_some());
        s.load_catalogs();
        s.load_catalogs();
        let reqs = crate::ext::test::take();
        let mut it = reqs.into_iter();
        let older = it.next().unwrap();
        let newer = it.next().unwrap();
        newer.answer(&mut s, Ok(addons_json(json!([{ "addon": "a", "id": "new", "name": "New", "kind": "movie", "on": true }]))));
        older.answer(&mut s, Ok(addons_json(json!([]))));
        assert_eq!(s.addons.as_ref().unwrap().catalogs.len(), 1);
    }

    #[test]
    fn import_preview_and_file_refusals_are_not_kept_and_the_form_builds_the_documented_body() {
        crate::ext::test::clear();
        let mut s = state();
        // A malformed 200 is not stored as a preview.
        s.import_preview(json!({ "source": "iptv", "link": "http://provider.invalid/get.php?username=u&password=p" }));
        let req = crate::ext::test::take().into_iter().next().unwrap();
        req.answer(&mut s, Ok(json!({ "error": "That link has no channels." })));
        assert!(s.ext.import.preview.is_none());
        assert_eq!(s.ext.import.note.as_deref(), Some("That link has no channels."));
        // A file's preview is stored only when it is a real preview; a bad answer keeps none.
        s.import_file("tivimate", "backup.tv", vec![0xde, 0xad]);
        let req = crate::ext::test::take().into_iter().next().unwrap();
        req.answer(&mut s, Ok(json!({ "plan": "", "source": "tivimate" })));
        assert!(s.ext.import.preview.is_none());
        assert!(s.ext.import.note.is_some());
        // The form's body uses camelCase keys and leaves unused credentials out.
        s.ext.import.source = "iptv".into();
        s.ext.import.link = TextEdit::new("http://provider.invalid/player_api.php?username=u&password=p");
        s.ext.import.include_secrets = true;
        let body = s.ext.import.body();
        assert_eq!(body, json!({ "source": "iptv", "link": "http://provider.invalid/player_api.php?username=u&password=p", "includeSecrets": true }));
        s.ext.import.link = TextEdit::new("");
        s.ext.import.url = TextEdit::new("http://provider.invalid");
        s.ext.import.username = TextEdit::new("u");
        s.ext.import.password = TextEdit::new("p").secure();
        s.ext.import.mac = TextEdit::new("00:11:22:33:44:55");
        assert_eq!(s.ext.import.body(), json!({ "source": "iptv", "url": "http://provider.invalid", "username": "u",
            "password": "p", "mac": "00:11:22:33:44:55", "includeSecrets": true }));
        s.ext.import.source = "stremio".into();
        s.ext.import.email = TextEdit::new("sam@example.invalid");
        s.ext.import.password = TextEdit::new("pw").secure();
        s.ext.import.profile = Some("main".into());
        assert_eq!(s.ext.import.body(), json!({ "source": "stremio", "email": "sam@example.invalid", "password": "pw", "includeSecrets": true, "profile": "main" }));
    }

    #[test]
    fn starting_the_app_asks_nothing_new() {
        crate::ext::test::clear();
        let s = state();
        assert!(crate::ext::test::take().is_empty(), "no add-on, debrid or import request at startup");
        assert!(s.ext.debrid.is_none() && s.ext.import.preview.is_none() && !s.ext.import.busy);
    }

    #[test]
    fn a_profile_switch_discards_a_preview_still_on_its_way() {
        crate::ext::test::clear();
        let app = App::new(AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let mut rt = rune::Runtime::new(s, crate::ui::view, (900.0, 700.0), rune::Env::new(true, 1.0));
        fn profiles(on: &str) -> Value {
            json!({ "profiles": [
                { "id": "main", "name": "Jask", "colour": 0, "active": on == "main", "subtitles": null },
                { "id": "sam", "name": "Sam", "colour": 1, "active": on == "sam", "subtitles": null }] })
        }
        rt.update(|s, tx| {
            s.take_profiles(profiles("main"), tx);
            s.import_preview(json!({ "source": "stremio", "email": "sam@example.invalid", "password": "pw", "includeSecrets": false }));
        });
        let old = crate::ext::test::take().into_iter().next().expect("preview request");
        assert_eq!(old.path, "/api/import/preview");
        rt.update(|s, tx| {
            s.take_profiles(profiles("sam"), tx);
            assert!(s.ext.import.preview.is_none() && !s.ext.import.busy, "the new profile's form is empty and idle");
        });
        old.answer(&mut rt.state, Ok(preview_json("main-plan")));
        assert!(rt.state.ext.import.preview.is_none(), "Main's preview must not appear in Sam's form");
        assert!(rt.state.ext.import.note.is_none());
        assert!(!rt.state.ext.import.busy);
    }

    #[test]
    fn an_account_reset_advances_every_counter_and_ignores_old_answers() {
        crate::ext::test::clear();
        let mut s = state();
        s.load_debrid();
        let old_load = crate::ext::test::take().into_iter().next().expect("old load");
        s.set_addon_row("a", "top", "movie", true);
        let old_toggle = crate::ext::test::take().into_iter().next().expect("old toggle");
        s.forget_account();
        s.load_debrid();
        let new_load = crate::ext::test::take().into_iter().next().expect("new load");
        s.set_addon_row("a", "new", "series", false);
        let new_toggle = crate::ext::test::take().into_iter().next().expect("new toggle");
        assert_eq!(s.ext.addons_pending, 1);
        old_load.answer(&mut s, Ok(debrid_json(Some("torbox"))));
        assert!(s.ext.debrid.is_none(), "the old account's debrid status must not land after a reset");
        old_toggle.answer(&mut s, Ok(addons_json(json!([{ "addon": "a", "id": "old", "name": "Old", "kind": "movie", "on": true }]))));
        assert_eq!(s.ext.addons_pending, 1, "a stale toggle must leave the new account's pending count alone");
        assert!(s.addons.is_none() && s.addon_note.is_none());
        new_load.answer(&mut s, Ok(debrid_json(Some("premiumize"))));
        assert_eq!(s.ext.debrid.as_ref().unwrap().active.as_deref(), Some("premiumize"));
        new_toggle.answer(&mut s, Ok(addons_json(json!([{ "addon": "a", "id": "new", "name": "New", "kind": "series", "on": false }]))));
        assert_eq!(s.ext.addons_pending, 0);
        assert_eq!(s.addons.as_ref().unwrap().catalogs[0].id, "new");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_four_hundred_refusal_keeps_its_sentence_and_an_unreadable_body_does_not() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let responses: [(&str, &[u8]); 2] = [
            ("400 Bad Request", b"{\"error\":\"That key was refused.\"}"),
            ("400 Bad Request", b"<html>bad gateway</html>"),
        ];
        let server = std::thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                // Read the whole request first: closing with its body unread resets the connection and the client never sees the reply.
                let mut request = Vec::new();
                let mut buf = [0u8; 512];
                loop {
                    let n = match stream.read(&mut buf) { Ok(0) | Err(_) => break, Ok(n) => n };
                    request.extend_from_slice(&buf[..n]);
                    let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let body_len = String::from_utf8_lossy(&request[..end]).lines().find_map(|line| {
                        let line = line.to_ascii_lowercase();
                        line.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())
                    }).unwrap_or(0);
                    if request.len() >= end + 4 + body_len { break; }
                }
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
            }
        });
        let target = format!("http://{addr}/api/import/preview");
        let refused = send_native(&target, "text/plain", b"{}", std::time::Duration::from_secs(5));
        assert_eq!(refusal(refused), Err("That key was refused.".to_string()));
        let unreadable = send_native(&target, "text/plain", b"{}", std::time::Duration::from_secs(5));
        assert_eq!(refusal(unreadable), Err(UNREACHABLE.to_string()));
        server.join().unwrap();
    }

    #[cfg(linked)]
    #[test]
    fn settings_changed_refreshes_only_the_named_status() {
        crate::ext::test::clear();
        let app = App::new(AppSpec::without_init("t", (900.0, 700.0), crate::ui::view));
        let s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        let mut rt = rune::Runtime::new(s, crate::ui::view, (900.0, 700.0), rune::Env::new(true, 1.0));
        rt.update(|s, tx| {
            crate::ext::test::clear();
            crate::devices::receive(s, tx, json!({ "type": "settingsChanged", "what": "debrid" }));
            let reqs = crate::ext::test::take();
            assert_eq!(reqs.len(), 1);
            assert_eq!((reqs[0].method, reqs[0].path.as_str()), ("GET", "/api/debrid"));
        });
        rt.update(|s, tx| {
            crate::ext::test::clear();
            crate::devices::receive(s, tx, json!({ "type": "settingsChanged", "what": "addons" }));
            let reqs = crate::ext::test::take();
            assert_eq!(reqs.len(), 1);
            assert_eq!((reqs[0].method, reqs[0].path.as_str()), ("GET", "/api/addons"));
        });
        rt.update(|s, tx| {
            crate::ext::test::clear();
            s.dest = crate::Dest::Settings;
            crate::devices::receive(s, tx, json!({ "type": "settingsChanged", "what": "import" }));
            let reqs = crate::ext::test::take();
            assert_eq!(reqs.len(), 1);
            assert_eq!((reqs[0].method, reqs[0].path.as_str()), ("GET", "/api/addons"));
        });
        rt.update(|s, tx| {
            crate::ext::test::clear();
            crate::devices::receive(s, tx, json!({ "type": "settingsChanged", "what": "something-else" }));
            assert!(crate::ext::test::take().is_empty(), "an unknown what asks nothing");
        });
    }
}
