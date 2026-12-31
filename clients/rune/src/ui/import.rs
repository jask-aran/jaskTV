//! Settings' import wizard: choose where to bring add-ons, playlists, saved titles and history from, preview what would
//! come over, then confirm and see what was added and what failed. Nothing is written until Confirm; a file is picked
//! here on a computer or phone, and a TV is told to open the same file on one of those where it syncs.
use super::*;
use serde_json::Value;

const MOST_BYTES: usize = 64 << 20;
const TOO_LARGE: &str = "That file is too large.";
const OPEN_TV: &str = "Open this on your phone or computer; it syncs here";

thread_local! { static READ_GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
fn bump_read_gen() -> u64 { READ_GEN.with(|g| { let n = g.get().wrapping_add(1); g.set(n); n }) }
fn current_read_gen() -> u64 { READ_GEN.with(|g| g.get()) }

/// Whether the wizard (or one of its TV keyboards) is open, by the Settings form name it borrows.
pub(crate) fn is_open(s: &State) -> bool { s.settings_form.is_some_and(|f| f == "import" || f.starts_with("import-")) }

/// Opens the wizard on an empty form, with nothing asked of core.
pub(crate) fn open(s: &mut State, tx: &mut Tx) {
    bump_read_gen();
    s.ext.reset_import();
    s.adding_playlist = false;
    s.settings_form = Some("import");
    s.tv_keyboard_shift = false;
    if tx.text_focused() { tx.blur(); }
    tx.focus_when_shown("import-source-stremio", true);
    tx.instant();
}

/// Back within the wizard: leaves an open key grid for the field it was editing, keeping what was typed; otherwise
/// closes the wizard and cancels any pending plan. False when the wizard isn't open.
pub(crate) fn back(s: &mut State, tx: &mut Tx) -> bool {
    if let Some(field) = active_field(s) {
        s.settings_form = Some("import");
        s.tv_keyboard_shift = false;
        tx.focus_when_shown(field, true);
        return true;
    }
    if !is_open(s) { return false; }
    close(s);
    true
}

/// Closes the wizard and discards its pending plan (if one was previewed) or its local form, without applying anything.
pub(crate) fn close(s: &mut State) {
    bump_read_gen();
    let plan = s.ext.import.preview.as_ref().map(|p| p.plan.clone()).filter(|p| !p.is_empty());
    if !s.ext.import.busy {
        if let Some(plan) = plan { s.import_cancel(&plan); }
    }
    s.ext.reset_import();
    s.settings_form = None;
    s.tv_keyboard_shift = false;
}

fn active_field(s: &State) -> Option<&'static str> {
    match s.settings_form { Some(f) if f.starts_with("import-") => Some(f), _ => None }
}

fn edit_ref<'a>(s: &'a State, key: &str) -> &'a rune::TextEdit {
    match key {
        "import-email" => &s.ext.import.email, "import-password" => &s.ext.import.password,
        "import-link" => &s.ext.import.link, "import-url" => &s.ext.import.url,
        "import-username" => &s.ext.import.username, "import-mac" => &s.ext.import.mac,
        _ => &s.ext.import.email,
    }
}

fn edit_mut<'a>(s: &'a mut State, key: &str) -> &'a mut rune::TextEdit {
    match key {
        "import-email" => &mut s.ext.import.email, "import-password" => &mut s.ext.import.password,
        "import-link" => &mut s.ext.import.link, "import-url" => &mut s.ext.import.url,
        "import-username" => &mut s.ext.import.username, "import-mac" => &mut s.ext.import.mac,
        _ => &mut s.ext.import.email,
    }
}

fn email_pick(s: &mut State) -> &mut rune::TextEdit { &mut s.ext.import.email }
fn password_pick(s: &mut State) -> &mut rune::TextEdit { &mut s.ext.import.password }
fn link_pick(s: &mut State) -> &mut rune::TextEdit { &mut s.ext.import.link }
fn url_pick(s: &mut State) -> &mut rune::TextEdit { &mut s.ext.import.url }
fn username_pick(s: &mut State) -> &mut rune::TextEdit { &mut s.ext.import.username }
fn mac_pick(s: &mut State) -> &mut rune::TextEdit { &mut s.ext.import.mac }

fn hint_of(key: &str) -> &'static str {
    match key {
        "import-email" => "Email", "import-password" => "Password",
        "import-link" => "Playlist link (Xtream, M3U or Stalker)", "import-url" => "Server address",
        "import-username" => "Username", "import-mac" => "MAC address (Stalker only)", _ => "Text",
    }
}

impl State {
    fn import_type(&mut self, ch: char) {
        let shift = self.tv_keyboard_shift;
        let Some(key) = active_field(self) else { return };
        let ch = if shift && ch.is_ascii_alphabetic() { ch.to_ascii_uppercase() } else { ch };
        edit_mut(self, key).text.push(ch);
    }
    fn import_backspace(&mut self) { if let Some(key) = active_field(self) { edit_mut(self, key).text.pop(); } }
    fn import_clear(&mut self) { if let Some(key) = active_field(self) { edit_mut(self, key).text.clear(); } }
    fn import_keyboard_done(&mut self, field: &'static str, tx: &mut Tx) {
        self.settings_form = Some("import");
        tx.focus_when_shown(field, true);
    }
}

fn set_source(s: &mut State, source: &'static str) {
    if s.ext.import.busy { return; }
    if s.ext.import.source != source {
        s.ext.import.source = source.to_string();
        (s.ext.import.preview, s.ext.import.report, s.ext.import.note, s.ext.import.file_name) = (None, None, None, None);
    }
    s.settings_form = Some("import");
    s.tv_keyboard_shift = false;
}

fn submit_preview(s: &mut State) {
    if s.ext.import.busy { return; }
    let source = s.ext.import.source.trim().to_ascii_lowercase();
    match source.as_str() {
        "stremio" if s.ext.import.email.text.trim().is_empty() || s.ext.import.password.text.trim().is_empty() => {
            s.ext.import.note = Some("Enter your Stremio email and password.".into());
            return;
        }
        "iptv" if s.ext.import.link.text.trim().is_empty() && s.ext.import.url.text.trim().is_empty() => {
            s.ext.import.note = Some("Paste a playlist link or enter the server address.".into());
            return;
        }
        "stremio" | "iptv" => {}
        _ => return,
    }
    let body = s.ext.import.body();
    s.import_preview(body);
}

fn apply_plan(s: &mut State) {
    if s.ext.import.busy { return; }
    let Some(p) = s.ext.import.preview.as_ref().filter(|p| p.apply) else { return };
    let plan = p.plan.clone();
    s.import_apply(&plan);
}

fn choose_file(s: &mut State, source: &'static str, tx: &mut Tx) {
    if s.ext.import.busy { return; }
    s.ext.import.note = None;
    let mut o = rune::FileDialogOptions::new().add_to_recent(false).confirm_label("Choose");
    o.title = if source == "nuvio" { "Choose a Nuvio backup" } else { "Choose a TiviMate backup" }.into();
    if source == "nuvio" { o = o.filter("Nuvio backup", &["json"]); }
    let pick = bump_read_gen();
    tx.pick_file(o, move |s: &mut State, r, _| picked_file(s, source, pick, r));
}

fn picked_file(s: &mut State, source: &'static str, pick: u64, r: rune::FileHandleResult) {
    if pick != current_read_gen() || !is_open(s) || s.ext.import.source != source { return; }
    match r {
        Ok(Some(file)) => start_read(s, source, file),
        Ok(None) => {}
        Err(_) => { s.ext.import.busy = false; s.ext.import.note = Some("Couldn’t open the file picker. Try again.".into()); }
    }
}

fn start_read(s: &mut State, source: &'static str, file: rune::FileHandle) {
    let name = file.name().to_string();
    if !is_open(s) || s.ext.import.source != source { return; }
    let read_ver = bump_read_gen();
    (s.ext.import.preview, s.ext.import.report, s.ext.import.note) = (None, None, None);
    s.ext.import.file_name = Some(name.clone());
    s.ext.import.busy = true;
    read_file(s, source, name, read_ver, file);
}

fn finish_read(s: &mut State, source: &'static str, name: &str, read_ver: u64, result: Result<Vec<u8>, String>) {
    if read_ver != current_read_gen() || !is_open(s) || s.ext.import.source != source || s.ext.import.file_name.as_deref() != Some(name) { return; }
    s.ext.import.busy = false;
    match result {
        Ok(bytes) => s.import_file(source, name, bytes),
        Err(e) => s.ext.import.note = Some(e),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_file_bytes(file: &rune::FileHandle) -> Result<Vec<u8>, String> {
    use std::io::Read;
    if file.size().is_some_and(|n| n > MOST_BYTES as u64) { return Err(TOO_LARGE.into()); }
    let reader = file.reader().map_err(|_| "That file didn’t open.".to_string())?;
    let mut buf = Vec::new();
    let mut limited = reader.take(MOST_BYTES as u64 + 1);
    limited.read_to_end(&mut buf).map_err(|_| "That file didn’t open.".to_string())?;
    if buf.len() > MOST_BYTES { Err(TOO_LARGE.into()) } else { Ok(buf) }
}

#[cfg(test)]
fn read_file(s: &mut State, source: &'static str, name: String, read_ver: u64, file: rune::FileHandle) {
    let result = read_file_bytes(&file);
    finish_read(s, source, &name, read_ver, result);
}

#[cfg(all(not(test), not(target_arch = "wasm32")))]
fn read_file(s: &mut State, source: &'static str, name: String, read_ver: u64, file: rune::FileHandle) {
    let handle = s.handle.clone();
    let read_name = name.clone();
    let spawned = std::thread::Builder::new().name("jasktv-import-file".into()).spawn(move || {
        let result = read_file_bytes(&file);
        handle.update(move |s, _| { s.enter(); finish_read(s, source, &read_name, read_ver, result); });
    });
    if spawned.is_err() { s.ext.import.busy = false; s.ext.import.note = Some("That file didn’t open.".into()); }
}

#[cfg(all(not(test), target_arch = "wasm32"))]
fn read_file(s: &mut State, source: &'static str, name: String, read_ver: u64, file: rune::FileHandle) {
    let handle = s.handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let result: Result<Vec<u8>, String> = async {
            if file.size().is_some_and(|n| n > MOST_BYTES as u64) { return Err(TOO_LARGE.to_string()); }
            let mut buf = Vec::new();
            loop {
                let left = MOST_BYTES as u64 + 1 - buf.len() as u64;
                if left == 0 { return Err(TOO_LARGE.to_string()); }
                let chunk = file.read_range(buf.len() as u64, left.min(1 << 20) as usize).await
                    .map_err(|_| "That file didn’t open.".to_string())?;
                if chunk.is_empty() { break; }
                buf.extend(chunk);
                if buf.len() > MOST_BYTES { return Err(TOO_LARGE.to_string()); }
            }
            Ok(buf)
        }.await;
        handle.update(move |s, _| { s.enter(); finish_read(s, source, &name, read_ver, result); });
    });
}

fn tv_field(s: &State, key: &'static str, hint: &str) -> El {
    let edit = edit_ref(s, key);
    let secure = matches!(key, "import-password");
    let shown = if edit.text.is_empty() { hint.to_string() }
        else if secure { "•".repeat(edit.text.chars().count()) } else { edit.text.clone() };
    let active = active_field(s) == Some(key);
    row().key(key).label(hint).w_full().h(if on_tv() { 40.0 } else { 44.0 }).radius(10.0).px(14.0).items_center().gap(8.0)
        .fill(white(if active { 0.12 } else { 0.06 })).border(1.0, white(if active { 0.3 } else { 0.12 })).cursor(Cursor::Pointer)
        .help("Edit with the on-screen keys").tv()
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if s.ext.import.busy { return; }
            s.settings_form = Some(key);
            s.tv_keyboard_shift = false;
            tx.focus_when_shown("import-kb-a", true);
        })
        .child(label(shown, if on_tv() { tv_metrics::BODY } else { 14.0 }, if edit.text.is_empty() { 400.0 } else { 500.0 },
            if edit.text.is_empty() { c(0x8A8A8A) } else { Color::WHITE }).truncate().grow(1.0).shrink())
        .child(icon(&icons::PENCIL, 14.5).color(white(0.55)))
}

fn field(s: &State, key: &'static str, hint: &str, pick: fn(&mut State) -> &mut rune::TextEdit) -> El {
    if on_tv() { tv_field(s, key, hint) } else { row().w_full().child(text_field(edit_ref(s, key), key, hint, pick)) }
}

fn fields(s: &State, keys: &[&'static str]) -> El {
    col().w_full().gap(8.0).children(keys.iter().map(|key| match *key {
        "import-email" => field(s, "import-email", hint_of("import-email"), email_pick),
        "import-password" => field(s, "import-password", hint_of("import-password"), password_pick),
        "import-link" => field(s, "import-link", hint_of("import-link"), link_pick),
        "import-url" => field(s, "import-url", hint_of("import-url"), url_pick),
        "import-username" => field(s, "import-username", hint_of("import-username"), username_pick),
        _ => field(s, "import-mac", hint_of("import-mac"), mac_pick),
    }))
}

fn source_button(s: &State, key: &'static str, name: &str, source: &'static str) -> El {
    let on = s.ext.import.source == source;
    if on { main_button(key, name, move |s, _| set_source(s, source)) }
    else { button(key, name, move |s, _| set_source(s, source)) }
}

fn block(title: &str, rows: Vec<El>) -> El {
    let body = col().w_full().radius(if on_tv() { 15.0 } else { 18.0 }).px(if on_tv() { 14.0 } else { 16.0 }).py(if on_tv() { 8.0 } else { 10.0 }).gap(8.0).children(rows);
    col().w_full().gap(if on_tv() { 9.0 } else { 10.0 })
        .child(label(title, if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.5 }, 600.0, white(0.6)).pl(3.0))
        .child(glass_flat(body))
}

fn summary_el(value: &Value, key: &str) -> El {
    const ROWS: [(&str, &str); 7] = [("addons", "Add-ons"), ("playlists", "Playlists"), ("saved", "Saved"), ("watched", "Watched"),
        ("progress", "In progress"), ("secrets", "Passwords and keys"), ("skipped", "Skipped")];
    col().key(key).w_full().gap(3.0).children(ROWS.iter().map(|(field, name)| {
        let n = value.get(*field).and_then(Value::as_u64).unwrap_or(0);
        label(format!("{name}: {n}"), if on_tv() { tv_metrics::BODY } else { 14.0 }, 500.0, c(INK)).wrap()
    }))
}

fn warnings_el(warnings: &[String]) -> El {
    col().key("import-warnings").w_full().max_h(if on_tv() { 150.0 } else { 180.0 }).min_h(0.0).scroll(ScrollSpec::default()).gap(4.0)
        .children(warnings.iter().map(|w| label(w.clone(), if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 400.0, c(0xFFD27A)).wrap()))
}

fn samples_el(samples: &[crate::model::ImportSample]) -> El {
    col().key("import-samples").w_full().max_h(130.0).min_h(0.0).scroll(ScrollSpec::default()).gap(2.0)
        .children(samples.iter().map(|s| label(format!("{}: {}", s.what, s.name), if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 400.0, c(0xDADADA)).wrap()))
}

fn failure_el(f: &Value) -> El {
    let what = f.get("what").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or("Item");
    let name = f.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or("");
    let why = f.get("why").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or("It didn’t work.");
    let words = if name.is_empty() { format!("{what}: {why}") } else { format!("{what} · {name}: {why}") };
    label(words, if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 400.0, c(0xFF9A8A)).wrap()
}

fn kb_id(ch: char) -> String {
    if ch.is_ascii_alphanumeric() { ch.to_string() } else { format!("s{}", ch as u32) }
}

fn char_key(ch: char, shown: char) -> El {
    el().key(format!("import-kb-{}", kb_id(ch))).label(shown.to_string()).h(30.0).min_w(30.0).grow(1.0).px(4.0).radius(8.0).center()
        .fill(white(0.12)).hover_fill(white(0.22)).cursor(Cursor::Pointer).tv()
        .on_press(move |s: &mut State, _: &mut Tx| s.import_type(ch))
        .child(label(shown.to_string(), 12.0, 600.0, Color::WHITE))
}

fn action_key(key: &'static str, words: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    el().key(key).label(words).h(30.0).min_w(38.0).grow(1.0).px(8.0).radius(8.0).center().fill(white(0.18)).hover_fill(white(0.3))
        .cursor(Cursor::Pointer).tv().on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
        .child(label(words, 11.5, 600.0, Color::WHITE))
}

fn keyboard(s: &State, field: &'static str) -> El {
    let shift = s.tv_keyboard_shift;
    let mut keys = col().key("import-keyboard").w_full().max_h(250.0).min_h(0.0).shrink().gap(5.0).px(16.0).py(10.0).fill(white(0.07)).scroll(ScrollSpec::default());
    keys = keys.child(label(format!("Typing: {}", hint_of(field)), if on_tv() { tv_metrics::CAPTION } else { 12.0 }, 500.0, white(0.7)).truncate());
    for row_chars in ["abcdefghij", "klmnopqrst", "uvwxyz"] {
        keys = keys.child(row().w_full().gap(5.0).children(row_chars.chars().map(|ch| {
            let shown = if shift && ch.is_ascii_alphabetic() { ch.to_ascii_uppercase() } else { ch };
            char_key(ch, shown)
        })));
    }
    for row_chars in ["1234567890", ".-_@:/?&=", "+,%#;'\"()", "!$*^~`<>", "[]{}|\\"] {
        keys = keys.child(row().w_full().gap(5.0).children(row_chars.chars().map(|ch| char_key(ch, ch))));
    }
    let toggle = if shift { "abc" } else { "ABC" };
    keys = keys.child(row().w_full().gap(5.0)
        .child(action_key("import-kb-shift", toggle, |s, _| s.tv_keyboard_shift = !s.tv_keyboard_shift))
        .child(action_key("import-kb-space", "Space", |s, _| s.import_type(' ')))
        .child(action_key("import-kb-back", "⌫", |s, _| s.import_backspace()))
        .child(action_key("import-kb-clear", "Clear", |s, _| s.import_clear()))
        .child(action_key("import-kb-done", "Done", move |s, tx| s.import_keyboard_done(field, tx))));
    keys
}

/// The switch for credentials a preview holds back unless asked for; changing it discards the old preview.
fn secrets_toggle(s: &State, name: &'static str) -> El {
    row().w_full().items_center().gap(12.0)
        .child(label(name, if on_tv() { tv_metrics::BODY } else { 14.0 }, 500.0, c(INK)).wrap().grow(1.0).shrink())
        .child(toggle("import-secrets", name, s.ext.import.include_secrets, |s, _| {
            if s.ext.import.busy { return; }
            s.ext.import.include_secrets = !s.ext.import.include_secrets;
            (s.ext.import.preview, s.ext.import.report, s.ext.import.note, s.ext.import.file_name) = (None, None, None, None);
        }).label(name))
}

fn file_source(s: &State, source: &'static str) -> Vec<El> {
    let mut out = Vec::new();
    if on_tv() {
        // No file can be chosen here, so a switch for what the file holds would do nothing.
        out.push(label(OPEN_TV, if on_tv() { tv_metrics::BODY } else { 14.0 }, 500.0, c(INK)).wrap());
        return out;
    }
    if source == "nuvio" {
        out.push(secrets_toggle(s, "Include passwords and keys from the backup"));
    }
    if let Some(name) = &s.ext.import.file_name {
        out.push(label(format!("Chosen file: {name}"), if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 500.0, c(0xDADADA)).wrap());
    }
    let words = if source == "nuvio" { "Choose Nuvio backup" } else { "Choose TiviMate backup" };
    out.push(row().w_full().child(main_button("import-pick-file", words, move |s, tx| choose_file(s, source, tx))));
    out
}

fn content(s: &State) -> El {
    let mut body = col().key("import-content").w_full().gap(12.0);
    if s.ext.import.busy && s.ext.import.applying {
        return body.child(row().key("import-applying").w_full().gap(10.0).items_center()
            .child(syncing::ring(16.0))
            .child(label("Applying…", if on_tv() { tv_metrics::BODY } else { 14.0 }, 600.0, c(INK))));
    }
    if let Some(note) = &s.ext.import.note {
        body = body.child(label(note.clone(), if on_tv() { tv_metrics::BODY } else { 13.0 }, 500.0, c(0xFF9A8A)).wrap().key("import-note"));
    }
    if let Some(rep) = &s.ext.import.report {
        let failed = rep.failed.clone();
        let mut rows = vec![summary_el(&rep.added, "import-added"), label(format!("Already there: {}", rep.unchanged), if on_tv() { tv_metrics::BODY } else { 14.0 }, 500.0, c(INK)).wrap()];
        if !failed.is_empty() {
            rows.push(label(format!("{} didn’t import", failed.len()), if on_tv() { tv_metrics::BODY } else { 13.0 }, 600.0, c(0xFF9A8A)).wrap());
            rows.push(col().key("import-failures").w_full().max_h(if on_tv() { 170.0 } else { 200.0 }).min_h(0.0).scroll(ScrollSpec::default()).gap(4.0)
                .children(failed.iter().map(failure_el)));
        }
        body = body.child(block("Result", rows));
        if !s.ext.import.busy {
            let mut buttons = row().w_full().gap(10.0).flex_wrap();
            if !failed.is_empty() && s.ext.import.preview.as_ref().is_some_and(|p| p.apply) {
                buttons = buttons.child(main_button("import-retry", "Retry failed", |s, _| apply_plan(s)));
            }
            buttons = buttons.child(button("import-cancel", "Cancel", |s, _| close(s)));
            body = body.child(buttons);
        }
        return body;
    }
    body = body.child(label("Bring add-ons, playlists, saved titles and watch history over from another app or provider. Nothing is added until you confirm.",
        if on_tv() { tv_metrics::BODY } else { 13.5 }, 400.0, c(DIM)).wrap());
    body = body.child(row().w_full().gap(8.0).flex_wrap()
        .child(source_button(s, "import-source-stremio", "Stremio", "stremio"))
        .child(source_button(s, "import-source-iptv", "IPTV", "iptv"))
        .child(source_button(s, "import-source-nuvio", "Nuvio backup", "nuvio"))
        .child(source_button(s, "import-source-tivimate", "TiviMate backup", "tivimate")));
    let source = s.ext.import.source.trim().to_ascii_lowercase();
    if source.is_empty() {
        body = body.child(label("Choose where to bring things over from.", if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 400.0, c(DIM)).wrap());
    } else if source == "stremio" {
        body = body.child(block("Stremio sign-in", vec![
            label("Signed in once to read your add-ons, saved titles and progress. Your password isn’t kept.", if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 400.0, c(DIM)).wrap(),
            fields(s, &["import-email", "import-password"]),
            secrets_toggle(s, "Include add-ons whose addresses hold keys"),
        ]));
    } else if source == "iptv" {
        body = body.child(block("IPTV provider", vec![
            label("Paste a playlist link, or enter the server address and login. Xtream, M3U and Stalker (with a MAC address) are recognised.",
                if on_tv() { tv_metrics::CAPTION } else { 13.0 }, 400.0, c(DIM)).wrap(),
            fields(s, &["import-link", "import-url", "import-username", "import-password", "import-mac"]),
        ]));
    } else if source == "nuvio" || source == "tivimate" {
        let src = if source == "nuvio" { "nuvio" } else { "tivimate" };
        body = body.child(block(if src == "nuvio" { "Nuvio backup" } else { "TiviMate backup" }, file_source(s, src)));
    }
    if s.ext.import.busy {
        let words = if matches!(source.as_str(), "nuvio" | "tivimate") { "Reading the file…" } else { "Previewing…" };
        body = body.child(label(words, if on_tv() { tv_metrics::BODY } else { 14.0 }, 500.0, c(DIM)).wrap().key("import-busy"));
    }
    if let Some(p) = &s.ext.import.preview {
        let mut rows = vec![summary_el(&p.summary, "import-summary")];
        if !p.warnings.is_empty() {
            rows.push(label("Warnings", if on_tv() { tv_metrics::CAPTION } else { 12.5 }, 600.0, c(0xFFD27A)).wrap());
            rows.push(warnings_el(&p.warnings));
        }
        if !p.samples.is_empty() {
            rows.push(label("Examples", if on_tv() { tv_metrics::CAPTION } else { 12.5 }, 600.0, white(0.7)).wrap());
            rows.push(samples_el(&p.samples));
        }
        if !p.apply {
            rows.push(label("This preview can’t be applied. Fix what the warnings say and preview again.", if on_tv() { tv_metrics::BODY } else { 13.0 }, 500.0, c(0xFF9A8A)).wrap());
        }
        if s.ext.import.busy {
            rows.push(label("Previewing…", if on_tv() { tv_metrics::BODY } else { 13.0 }, 500.0, c(DIM)).wrap());
        }
        body = body.child(block("Preview", rows));
    }
    if !s.ext.import.busy {
        let mut buttons = row().w_full().gap(10.0).flex_wrap();
        if source == "stremio" || source == "iptv" {
            buttons = buttons.child(main_button("import-preview", "Preview", |s, _| submit_preview(s)));
        }
        if s.ext.import.preview.as_ref().is_some_and(|p| p.apply) {
            buttons = buttons.child(main_button("import-confirm", "Confirm", |s, _| apply_plan(s)));
        }
        buttons = buttons.child(button("import-cancel", "Cancel", |s, _| close(s)));
        body = body.child(buttons);
    }
    body
}

fn header(s: &State, tv: bool) -> El {
    let close_btn = glass_circle(&icons::CLOSE, "Close", if tv { 38.0 } else if compact() { 40.0 } else { 32.0 })
        .key("import-close").on_press(|s: &mut State, _: &mut Tx| close(s));
    row().w_full().items_center().gap(12.0).px(if tv { 24.0 } else { 20.0 }).pt(if tv { 18.0 } else { 16.0 }).pb(10.0)
        .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0)
            .child(label("Bring things over", if tv { tv_metrics::DIALOG_TITLE } else { 20.0 }, 700.0, c(INK)).truncate())
            .child(label("From another app or an IPTV provider", if tv { tv_metrics::CAPTION } else { 13.0 }, 400.0, c(DIM)).truncate()))
        .child(close_btn)
}

/// The wizard over the current page: a computer's modal, a phone's full-screen sheet, or a TV's full-screen page.
pub(crate) fn panel(s: &State, w: f32, h: f32) -> El {
    let tv = on_tv();
    let phone = !tv && compact();
    let body_el = content(s);
    if tv {
        let mut stack = col().key("import-panel").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(c(CANVAS))
            .child(header(s, true))
            .child(col().key("import-body").w_full().grow(1.0).shrink().min_h(0.0).scroll(ScrollSpec::default()).px(24.0).pb(16.0).child(body_el));
        if let Some(field) = active_field(s) { stack = stack.child(keyboard(s, field)); }
        return stack.instant_changes().transition(rune::Transition::none()).role("dialog").label("Bring things over").modal(true, |s: &mut State| close(s)).directional_focus();
    }
    if phone {
        let panel = col().key("import-panel").w(w).h(h).gap(0.0)
            .child(header(s, false))
            .child(col().key("import-body").w_full().grow(1.0).shrink().min_h(0.0).scroll(ScrollSpec::default()).px(16.0).pb(16.0).child(body_el));
        return col().key("import-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(c(CANVAS)).instant_changes().transition(rune::Transition::none()).child(
            glass_sheet(panel, 24.0, 0.6).role("dialog").label("Bring things over").modal(true, |s: &mut State| close(s)).directional_focus());
    }
    let max_h = (h - 48.0).max(260.0);
    let width = (w - 80.0).clamp(320.0, 620.0);
    let panel = col().key("import-panel").w(width).max_h(max_h).min_h(0.0).gap(0.0)
        .child(header(s, false))
        .child(col().key("import-body").w_full().min_h(0.0).max_h(max_h - 64.0).scroll(ScrollSpec::default()).px(20.0).pb(18.0).child(body_el));
    col().key("import-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.35)).instant_entrances().instant_changes().transition(rune::Transition::none()).center().child(
        sheet_glass(s, panel, 32.0, 0.6).role("dialog").label("Bring things over").modal(true, |s: &mut State| close(s)).directional_focus())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec, TextEdit};

    const FRAME: f64 = 1.0 / 60.0;

    fn size() -> (f32, f32) { if on_tv() { (960.0, 540.0) } else if forced_phone() { (412.0, 900.0) } else { (1400.0, 900.0) } }

    fn runtime() -> rune::Runtime<State> {
        let size = size();
        let app = App::new(AppSpec::without_init("t", size, view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.library = Some(Library::default());
        (s.dest, s.settings_page) = (Dest::Settings, Some(settings::Page::Sources));
        let mut rt = rune::Runtime::new(s, view, size, rune::Env::new(true, 1.0));
        rt.hooks.on_key_capture = Some(crate::on_key);
        frames(&mut rt, 20);
        rt
    }

    fn frames(rt: &mut rune::Runtime<State>, n: usize) { for _ in 0..n { rt.frame(FRAME as _); } }

    fn at(rt: &rune::Runtime<State>, key: &str) -> [f32; 4] { rt.presented(key).unwrap_or_else(|| panic!("no {key}")).0 }

    fn click(rt: &mut rune::Runtime<State>, key: &str) {
        let _ = at(rt, key);
        rt.update(|_, tx| tx.scroll_into_view(key));
        frames(rt, 12);
        rt.click(key);
        frames(rt, 5);
    }

    fn says(rt: &rune::Runtime<State>, words: &str) -> bool {
        rt.elements().iter().any(|e| [e.text.as_deref(), e.label.as_deref(), e.accessible_name.as_deref()].into_iter().flatten().any(|t| t.contains(words)))
    }

    fn opened() -> rune::Runtime<State> {
        let mut rt = runtime();
        rt.update(|s, tx| open(s, tx));
        frames(&mut rt, 20);
        assert!(is_open(&rt.state) && rt.presented("import-panel").is_some(), "the wizard is up");
        rt
    }

    fn preview(plan: &str, warnings: Vec<String>, apply: bool) -> crate::model::ImportPreview {
        serde_json::from_value(serde_json::json!({ "plan": plan, "source": "stremio", "expires": 1700000000000i64,
            "summary": { "addons": 2, "playlists": 0, "saved": 3, "watched": 4, "progress": 1, "secrets": 0, "skipped": 1 },
            "warnings": warnings, "samples": [{ "what": "addon", "name": "lists.example" }], "apply": apply })).unwrap()
    }

    fn report(failed: Vec<Value>) -> crate::model::ImportReport {
        serde_json::from_value(serde_json::json!({
            "added": { "addons": 2, "playlists": 0, "saved": 3, "watched": 4, "progress": 1, "secrets": 0, "skipped": 0 },
            "unchanged": 1, "failed": failed })).unwrap()
    }

    fn answer_preview(rt: &mut rune::Runtime<State>, p: crate::model::ImportPreview) {
        rt.update(|s, _| { s.ext.import.busy = false; s.ext.import.password = TextEdit::new("").secure(); s.ext.import.preview = Some(p); });
        frames(rt, 8);
    }

    fn answer_report(rt: &mut rune::Runtime<State>, rep: crate::model::ImportReport) {
        rt.update(|s, _| { s.ext.import.busy = false; s.ext.import.applying = false; s.ext.import.report = Some(rep); });
        frames(rt, 8);
    }

    fn stremio_form(rt: &mut rune::Runtime<State>) {
        click(rt, "import-source-stremio");
        rt.update(|s, _| {
            s.ext.import.email = TextEdit::new("sam@example.invalid");
            s.ext.import.password = TextEdit::new("pw").secure();
        });
        frames(rt, 5);
    }

    #[test]
    fn nothing_is_asked_until_a_source_is_submitted_and_preview_confirm_result_follow_in_order() {
        let mut rt = opened();
        assert!(!rt.state.ext.import.busy, "opening asks nothing");
        click(&mut rt, "import-source-stremio");
        assert!(!rt.state.ext.import.busy, "choosing a source asks nothing");
        assert!(rt.presented("import-confirm").is_none(), "no confirm before a preview");
        click(&mut rt, "import-preview");
        assert!(!rt.state.ext.import.busy && rt.state.ext.import.note.is_some(), "an empty form does not ask");
        assert!(says(&rt, "Enter your Stremio email and password."));
        stremio_form(&mut rt);
        assert!(!rt.state.ext.import.busy, "typing asks nothing");
        click(&mut rt, "import-preview");
        assert!(rt.state.ext.import.busy && rt.state.ext.import.preview.is_none(), "only Preview submits the form");
        answer_preview(&mut rt, preview("p1", vec![], true));
        assert!(says(&rt, "Add-ons: 2") && says(&rt, "Watched: 4") && says(&rt, "addon: lists.example"));
        assert!(rt.presented("import-confirm").is_some(), "Confirm follows a usable preview");
        click(&mut rt, "import-confirm");
        assert!(rt.state.ext.import.applying && rt.state.ext.import.busy, "Confirm applies the previewed plan");
        assert!(says(&rt, "Applying…"));
        assert!(rt.presented("import-confirm").is_none() && rt.presented("import-cancel").is_none(), "no buttons while applying");
        answer_report(&mut rt, report(vec![serde_json::json!({ "what": "addon", "name": "bad.example", "why": "refused" })]));
        assert!(says(&rt, "Add-ons: 2") && says(&rt, "Already there: 1") && says(&rt, "addon · bad.example: refused"));
        assert!(rt.presented("import-confirm").is_none(), "a result is not previewed again");
        assert!(rt.presented("import-retry").is_some() && rt.presented("import-cancel").is_some());
        click(&mut rt, "import-retry");
        assert!(rt.state.ext.import.applying && rt.state.ext.import.busy, "Retry failed applies the same plan again");
        answer_report(&mut rt, report(vec![]));
        assert!(rt.presented("import-retry").is_none(), "nothing left to retry");
        click(&mut rt, "import-cancel");
        assert!(!is_open(&rt.state) && rt.presented("import-panel").is_none(), "cancel closes the wizard");
    }

    #[test]
    fn cancel_before_confirm_writes_nothing_and_discards_the_preview_plan() {
        crate::ext::test::clear();
        let mut rt = opened();
        click(&mut rt, "import-source-iptv");
        rt.update(|s, _| s.ext.import.link = TextEdit::new("http://provider.invalid/get.php?username=u&password=p"));
        frames(&mut rt, 4);
        click(&mut rt, "import-cancel");
        assert!(!rt.state.ext.import.busy && !rt.state.ext.import.applying, "backing out before submitting asks nothing");
        assert!(!is_open(&rt.state) && rt.presented("import-panel").is_none(), "the wizard closes");
        assert!(rt.state.ext.import.source.is_empty() && rt.state.ext.import.link.text.is_empty(), "the next visit starts clean");
        assert!(crate::ext::test::take().is_empty(), "leaving with no preview asks core nothing");

        let mut rt = opened();
        click(&mut rt, "import-source-iptv");
        rt.update(|s, _| s.ext.import.link = TextEdit::new("http://provider.invalid/get.php"));
        frames(&mut rt, 4);
        click(&mut rt, "import-preview");
        assert!(rt.state.ext.import.busy && rt.state.ext.import.preview.is_none());
        answer_preview(&mut rt, preview("p2", vec![], true));
        assert!(rt.presented("import-confirm").is_some());
        click(&mut rt, "import-cancel");
        assert!(!rt.state.ext.import.applying, "cancel never applies the plan");
        assert!(!is_open(&rt.state) && rt.state.ext.import.preview.is_none(), "the preview plan is discarded locally");
        let reqs = crate::ext::test::take();
        assert!(!reqs.iter().any(|r| r.path.as_str() == "/api/import/apply"), "cancel never applies the plan");
        let cancel = reqs.iter().find(|r| r.path.as_str() == "/api/import/cancel").expect("the preview plan is cancelled on core");
        assert_eq!(cancel.json(), serde_json::json!({ "plan": "p2" }));

        // A preview still on its way when the wizard closes must not land in it afterwards.
        crate::ext::test::clear();
        let mut rt = opened();
        click(&mut rt, "import-source-iptv");
        rt.update(|s, _| s.ext.import.link = TextEdit::new("http://provider.invalid/get.php"));
        frames(&mut rt, 4);
        click(&mut rt, "import-preview");
        let pending = crate::ext::test::take().into_iter().next().expect("the preview request");
        rt.update(|s, tx| assert!(back(s, tx), "Back closes the wizard while a preview is on its way"));
        frames(&mut rt, 6);
        assert!(!is_open(&rt.state) && !rt.state.ext.import.busy, "the wizard closes at once");
        rt.update(|s, _| pending.answer(s, Ok(serde_json::json!({ "plan": "late", "source": "iptv",
            "summary": {}, "warnings": [], "samples": [], "apply": true }))));
        assert!(rt.state.ext.import.preview.is_none() && !rt.state.ext.import.busy, "the late preview is discarded");
    }

    #[test]
    fn a_preview_that_cannot_be_applied_has_no_confirm() {
        let mut rt = opened();
        stremio_form(&mut rt);
        click(&mut rt, "import-preview");
        answer_preview(&mut rt, preview("p3", vec!["TiviMate encrypted backups can’t be read".into()], false));
        assert!(rt.presented("import-confirm").is_none(), "apply:false never offers Confirm");
        assert!(says(&rt, "This preview can’t be applied.") && says(&rt, "TiviMate encrypted backups can’t be read"));
        click(&mut rt, "import-cancel");
        assert!(!is_open(&rt.state));
    }

    #[test]
    fn long_warnings_scroll_and_failures_are_never_truncated() {
        let long_warning = "A warning that keeps going. ".repeat(90);
        let mut rt = opened();
        stremio_form(&mut rt);
        click(&mut rt, "import-preview");
        answer_preview(&mut rt, preview("p4", vec![long_warning.clone()], true));
        let els = rt.elements();
        let warn = els.iter().find(|e| e.text.as_deref() == Some(long_warning.as_str())).expect("the whole warning is drawn");
        assert!(warn.wrap && !warn.truncate && !warn.text_cut, "warnings wrap without truncation: {warn:?}");
        let list = els.iter().find(|e| e.key.as_deref() == Some("import-warnings")).expect("warnings scroller");
        assert!(list.scroll_axes[1], "long warnings sit in a vertical scroller");
        click(&mut rt, "import-confirm");
        assert!(rt.state.ext.import.applying);
        let failed: Vec<Value> = (0..14).map(|n| serde_json::json!({
            "what": "progress", "name": format!("Item {n} with a long name that must all be shown"),
            "why": format!("Reason {n}: {}", "because the provider refused it ".repeat(6)) })).collect();
        answer_report(&mut rt, report(failed));
        let els = rt.elements();
        for n in [0usize, 7, 13] {
            let name = format!("Item {n} with a long name that must all be shown");
            let why = format!("Reason {n}: {}", "because the provider refused it ".repeat(6));
            let want = format!("progress · {name}: {why}");
            let f = els.iter().find(|e| e.text.as_deref() == Some(want.as_str())).unwrap_or_else(|| panic!("failure {n} is fully drawn"));
            assert!(f.wrap && !f.truncate && !f.text_cut, "failure {n} is not truncated: {f:?}");
        }
        let list = els.iter().find(|e| e.key.as_deref() == Some("import-failures")).expect("failures scroller");
        assert!(list.scroll_axes[1], "many failures scroll instead of being cut");
        assert!(rt.presented("import-retry").is_some(), "failed rows can be retried");
    }

    #[test]
    fn a_tv_file_source_says_to_open_it_elsewhere_and_a_pick_previews_locally() {
        let mut rt = opened();
        click(&mut rt, "import-source-nuvio");
        assert!(!rt.state.ext.import.busy, "choosing a file source asks nothing");
        if on_tv() {
            assert!(says(&rt, OPEN_TV), "the TV is shown where to open the file");
            assert!(rt.presented("import-pick-file").is_none(), "a TV has no file picker");
            assert!(rt.presented("toggle-import-secrets").is_none(), "a TV can't choose the backup, so the secrets switch would do nothing");
            click(&mut rt, "import-source-tivimate");
            assert!(says(&rt, OPEN_TV), "the same for TiviMate");
            assert!(rt.presented("import-pick-file").is_none());
            assert!(!rt.state.ext.import.busy, "nothing is asked for a file on a TV");
            return;
        }
        assert!(!says(&rt, OPEN_TV));
        assert!(rt.presented("toggle-import-secrets").is_some(), "Nuvio offers secrets off by default");
        assert!(!rt.state.ext.import.include_secrets);
        click(&mut rt, "toggle-import-secrets");
        assert!(rt.state.ext.import.include_secrets);
        click(&mut rt, "import-pick-file");
        assert!(rt.file_dialog().is_some(), "the file picker opens");
        rt.resolve_file_dialog_handle(Some(rune::FileHandle::from_bytes("backup.json", b"{\"format\":\"nuvio-backup\"}".to_vec()))).unwrap();
        frames(&mut rt, 6);
        assert!(rt.state.ext.import.busy, "picking the file submits the preview");
        assert_eq!(rt.state.ext.import.file_name.as_deref(), Some("backup.json"));
        assert!(says(&rt, "Chosen file: backup.json"));
    }

    /// Core leaves keyed add-ons out of a Stremio import unless includeSecrets is set, on every layout.
    #[test]
    fn stremio_offers_the_include_secrets_switch_on_every_layout() {
        let mut rt = opened();
        click(&mut rt, "import-source-stremio");
        assert!(says(&rt, "Include add-ons whose addresses hold keys"), "the switch names what it includes");
        assert!(!rt.state.ext.import.include_secrets);
        click(&mut rt, "toggle-import-secrets");
        assert!(rt.state.ext.import.include_secrets, "the switch sets what Preview sends as includeSecrets");
        click(&mut rt, "toggle-import-secrets");
        assert!(!rt.state.ext.import.include_secrets);
    }

    #[test]
    fn a_tv_types_into_the_wizard_fields_with_the_key_grid() {
        if !on_tv() { return; }
        let mut rt = opened();
        click(&mut rt, "import-source-stremio");
        click(&mut rt, "import-email");
        assert!(rt.presented("import-keyboard").is_some(), "tapping a field opens the key grid");
        click(&mut rt, "import-kb-a");
        click(&mut rt, "import-kb-s64");
        click(&mut rt, "import-kb-b");
        assert_eq!(rt.state.ext.import.email.text, "a@b");
        click(&mut rt, "import-kb-shift");
        click(&mut rt, "import-kb-c");
        assert_eq!(rt.state.ext.import.email.text, "a@bC");
        click(&mut rt, "import-kb-back");
        click(&mut rt, "import-kb-done");
        assert_eq!(rt.state.ext.import.email.text, "a@b");
        assert!(rt.presented("import-keyboard").is_none() && rt.presented("import-email").is_some(), "Done returns to the field");
        click(&mut rt, "import-password");
        click(&mut rt, "import-kb-x");
        assert_eq!(rt.state.ext.import.password.text, "x");
        assert!(rt.presented("import-kb-x").is_some());
        click(&mut rt, "import-kb-clear");
        assert!(rt.state.ext.import.password.text.is_empty(), "secure fields too");
    }

    #[test]
    fn a_tv_key_grid_has_every_printable_symbol_and_types_a_password_with_them() {
        if !on_tv() { return; }
        let mut rt = opened();
        click(&mut rt, "import-source-stremio");
        click(&mut rt, "import-password");
        assert!(rt.presented("import-keyboard").is_some(), "tapping the password opens the key grid");
        let missing: Vec<char> = (33u8..=126).map(char::from)
            .filter(|ch| rt.presented(&format!("import-kb-{}", kb_id(ch.to_ascii_lowercase()))).is_none())
            .collect();
        assert!(missing.is_empty(), "no printable ASCII character is missing from the TV key grid: {missing:?}");
        let want = r"Summer2024!$*^~`<>[]{}\|";
        for ch in want.chars() {
            let shift = ch.is_ascii_uppercase();
            if shift { click(&mut rt, "import-kb-shift"); }
            click(&mut rt, &format!("import-kb-{}", kb_id(ch.to_ascii_lowercase())));
            if shift { click(&mut rt, "import-kb-shift"); }
        }
        assert_eq!(rt.state.ext.import.password.text, want);
    }

    #[test]
    fn back_leaves_the_key_grid_keeping_typed_text_and_a_second_back_cancels_the_plan() {
        if !on_tv() { return; }
        let mut rt = opened();
        click(&mut rt, "import-source-stremio");
        click(&mut rt, "import-email");
        for key in ["import-kb-a", "import-kb-s64", "import-kb-b"] { click(&mut rt, key); }
        click(&mut rt, "import-password");
        click(&mut rt, "import-kb-x");
        rt.update(|s, _| s.ext.import.preview = Some(preview("p9", vec![], true)));
        frames(&mut rt, 8);
        rt.update(|s, tx| assert!(back(s, tx), "Back with the key grid open is handled"));
        frames(&mut rt, 8);
        assert!(is_open(&rt.state), "Back leaves the wizard open");
        assert_eq!(rt.state.settings_form, Some("import"), "the key grid closes");
        assert_eq!(rt.state.ext.import.email.text, "a@b");
        assert_eq!(rt.state.ext.import.password.text, "x", "the partly typed password is kept");
        assert!(rt.presented("import-keyboard").is_none() && rt.presented("import-password").is_some(),
            "the grid goes and the field returns");
        let mut focus = None;
        rt.update(|_, tx| focus = tx.focused().map(str::to_string));
        assert_eq!(focus.as_deref(), Some("import-password"), "focus returns to the field the grid edited");
        assert!(rt.state.ext.import.preview.is_some(), "leaving the grid keeps the previewed plan");
        rt.update(|s, tx| assert!(back(s, tx), "Back in the wizard is handled"));
        frames(&mut rt, 8);
        assert!(!is_open(&rt.state) && rt.state.settings_form.is_none(), "a second Back closes the wizard");
        assert!(rt.state.ext.import.preview.is_none() && !rt.state.ext.import.busy, "closing cancels and discards the pending plan");
        rt.update(|s, tx| assert!(!back(s, tx), "Back outside the wizard is not handled"));
    }
}
