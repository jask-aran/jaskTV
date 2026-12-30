//! Settings' parts for add-on rows, debrid and bringing things over from other apps. Rows only draw what
//! `State::ext` holds and call its actions; nothing is asked until a control is pressed.
use super::*;
use super::settings::{inset, opener, small};
use crate::model::{ImportPreview, ImportReport};

const SERVICES: [(&str, &str); 3] = [("torbox", "TorBox"), ("premiumize", "Premiumize"), ("realdebrid", "Real-Debrid")];

fn source_name(source: &str) -> &str { match source { "stremio" => "Stremio", "iptv" => "IPTV", "nuvio" => "Nuvio", "tivimate" => "TiviMate", other => other } }

/// The Stremio add-ons section's checklist of catalog rows: which rows show on Home, Movies and Shows.
pub(super) fn catalog_rows(s: &State) -> Vec<El> {
    let Some(a) = s.addons.as_ref() else { return Vec::new() };
    if a.addons.is_empty() { return Vec::new(); }
    let mut rows = vec![setting("Rows", Some("Which add-on rows show on Home, Movies and Shows"), opener("addon-rows", s, "Choose"))];
    if s.settings_form == Some("addon-rows") {
        if a.catalogs.is_empty() {
            rows.push(inset(small("No catalog rows yet. Add an add-on with catalogs.")));
        } else {
            for (i, cat) in a.catalogs.iter().enumerate() {
                let (addon, id, kind, on) = (cat.addon.clone(), cat.id.clone(), cat.kind.clone(), cat.on);
                let name = a.addons.iter().find(|x| x.id == cat.addon).map_or(cat.addon.as_str(), |x| x.name.as_str());
                let label_kind = if cat.kind == "series" { "Shows" } else { "Movies" };
                rows.push(row().key(format!("addon-row-{i}")).w_full().min_h(44.0).px(16.0).py(6.0).gap(12.0).items_center().cursor(Cursor::Pointer)
                    .hover_fill(white(0.06)).tv().on_press(move |s: &mut State, _: &mut Tx| set_row(s, &addon, &id, &kind, !on))
                    .child(el().size(20.0, 20.0).radius(6.0).center().shrink()
                        .fill(if on { Color::WHITE } else { white(0.0) }).border(1.5, if on { white(0.9) } else { white(0.35) })
                        .children(on.then(|| icon(&icons::CHECK, 12.0).color(Color::BLACK))))
                    .child(col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                        .child(label(format!("{name} · {}", cat.name), if on_tv() { tv_metrics::SETTINGS_TITLE } else { 14.0 }, 600.0, c(INK)).truncate())
                        .child(label(label_kind, if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.0 }, 400.0, white(0.55)).truncate())));
            }
        }
    }
    rows
}

/// The click goes through here so tests can see which row was asked for; the request itself is ext.rs's.
fn set_row(s: &mut State, addon: &str, catalog: &str, kind: &str, on: bool) {
    #[cfg(test)]
    LAST_ROW.with(|l| *l.borrow_mut() = Some((addon.to_string(), catalog.to_string(), kind.to_string(), on)));
    s.set_addon_row(addon, catalog, kind, on);
}

#[cfg(test)]
thread_local! { static LAST_ROW: std::cell::RefCell<Option<(String, String, String, bool)>> = const { std::cell::RefCell::new(None) }; }
#[cfg(test)]
pub(super) fn last_row() -> Option<(String, String, String, bool)> { LAST_ROW.with(|l| l.borrow().clone()) }

/// Debrid keys: one active service, each set or removed on its own row. The key field starts empty and is
/// never filled from a status (statuses have no key in them).
pub(super) fn debrid(s: &State) -> Vec<El> {
    let mut rows = Vec::new();
    let Some(st) = s.ext.debrid.as_ref() else {
        rows.push(inset(small("Loading…")));
        return rows;
    };
    for (service, name) in SERVICES {
        let set = st.services.iter().find(|x| x.service == service).is_some_and(|x| x.set);
        let active = st.active.as_deref() == Some(service);
        let sub = if set { Some(if active { "Connected · the active service" } else { "Connected" }) } else { None };
        let control = if set {
            button(format!("debrid-remove-{service}"), "Remove", move |s, _| s.remove_debrid(service))
        } else {
            button(format!("debrid-set-{service}"), "Set key", move |s, _| {
                s.ext.debrid_service = Some(service.into());
                s.ext.debrid_key = rune::TextEdit::new("").secure();
                s.ext.debrid_note = None;
            })
        };
        rows.push(setting(name, sub, control));
        if !set && s.ext.debrid_service.as_deref() == Some(service) {
            rows.push(inset(col().w_full().gap(8.0)
                .child(row().w_full().child(text_field(&s.ext.debrid_key, "debrid-key", "Paste your API key", |s| &mut s.ext.debrid_key)))
                .child(row().w_full().gap(10.0).pt(2.0)
                    .child(main_button("debrid-save", if s.ext.debrid_busy { "Checking…" } else { "Save key" }, move |s, _| {
                        let key = s.ext.debrid_key.text.clone();
                        s.set_debrid(service, &key);
                    }))
                    .child(button("debrid-cancel", "Cancel", |s, _| {
                        s.ext.debrid_service = None;
                        s.ext.debrid_key = rune::TextEdit::new("").secure();
                        s.ext.debrid_note = None;
                    })))));
        }
    }
    if let Some(note) = &s.ext.debrid_note { rows.push(inset(small(note.clone()))); }
    rows
}

/// "Bring things over": the entry row, and while open the wizard's current step. Preview writes nothing;
/// Confirm is only offered when core says the preview can be applied.
pub(super) fn bring_over(s: &State) -> Vec<El> {
    let mut rows = vec![setting("Bring things over", Some("Add-ons, lists, saved titles and history from Stremio, IPTV, Nuvio or TiviMate"),
        button("import-open", "Open", |s, _| { s.ext.import.reset(); s.settings_form = Some("import"); }))];
    if s.settings_form == Some("import") { rows.extend(wizard(s)); }
    rows
}

fn summary_line(summary: &serde_json::Value) -> String {
    let n = |k: &str| summary[k].as_u64().unwrap_or(0);
    format!("Add-ons {} · Playlists {} · Saved {} · Watched {} · Progress {} · Secrets {} · Skipped {}",
        n("addons"), n("playlists"), n("saved"), n("watched"), n("progress"), n("secrets"), n("skipped"))
}

fn close_button(s: &State) -> El {
    button("import-close", "Close", |s, _| {
        if s.ext.import.busy { return; }
        if let Some(plan) = s.ext.import.preview.as_ref().map(|p| p.plan.clone()) { s.import_cancel(&plan); }
        s.ext.import.reset();
        s.settings_form = None;
    })
}

fn wizard(s: &State) -> Vec<El> {
    let ui = &s.ext.import;
    let mut rows = Vec::new();
    if let Some(p) = &ui.preview {
        if let Some(rep) = &ui.report { return result_rows(s, p, rep); }
        rows.push(inset(small(format!("From {}", source_name(&p.source)))));
        rows.push(inset(small(summary_line(&p.summary))));
        for w in &p.warnings { rows.push(inset(label(w.clone(), if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.5 }, 500.0, c(0xFF9A8A)).wrap())); }
        if !p.samples.is_empty() {
            let mut list = col().w_full().gap(3.0);
            for sm in p.samples.iter().take(12) { list = list.child(small(format!("{}: {}", sm.what, sm.name))); }
            rows.push(inset(list));
        }
        if p.source.eq_ignore_ascii_case("nuvio") {
            rows.push(setting("Include saved passwords and keys", Some("Unchecked: they are left out of the import"),
                toggle("import-secrets", "Include saved passwords and keys", ui.include_secrets, |s, _| s.ext.import.include_secrets = !s.ext.import.include_secrets)));
        }
        if let Some(note) = &ui.note { rows.push(inset(small(note.clone()))); }
        let mut go = row().w_full().gap(10.0).flex_wrap();
        if p.apply {
            let plan = p.plan.clone();
            go = go.child(main_button("import-confirm", if ui.busy && ui.applying { "Applying…" } else { "Confirm" }, move |s, _| s.import_apply(&plan)));
        } else {
            go = go.child(inset(small("This preview can’t be applied. Nothing has been changed.")));
        }
        let plan = p.plan.clone();
        go = go.child(button("import-cancel", "Cancel", move |s, _| s.import_cancel(&plan))).child(close_button(s));
        rows.push(inset(go));
        return rows;
    }
    let src = ui.source.as_str();
    let mut choose = row().w_full().gap(8.0).flex_wrap();
    for (id, name) in [("stremio", "Stremio"), ("iptv", "IPTV"), ("nuvio", "Nuvio"), ("tivimate", "TiviMate")] {
        choose = choose.child(if src == id { main_button(format!("import-src-{id}"), name, move |s, _| pick_source(s, id)) }
            else { button(format!("import-src-{id}"), name, move |s, _| pick_source(s, id)) });
    }
    rows.push(inset(choose));
    match src {
        "stremio" => {
            rows.push(inset(col().w_full().gap(8.0)
                .child(row().w_full().child(text_field(&ui.email, "import-email", "Stremio email", |s| &mut s.ext.import.email)))
                .child(row().w_full().child(text_field(&ui.password, "import-password", "Stremio password", |s| &mut s.ext.import.password)))));
            rows.push(inset(row().w_full().gap(10.0).pt(2.0).child(preview_button(s)).child(close_button(s))));
        }
        "iptv" => {
            rows.push(inset(col().w_full().gap(8.0)
                .child(row().w_full().child(text_field(&ui.link, "import-link", "M3U, Xtream or Stalker link", |s| &mut s.ext.import.link)))
                .child(row().w_full().child(text_field(&ui.url, "import-url", "Or server address", |s| &mut s.ext.import.url)))
                .child(row().w_full().child(text_field(&ui.username, "import-user", "Username", |s| &mut s.ext.import.username)))
                .child(row().w_full().child(text_field(&ui.password, "import-password", "Password", |s| &mut s.ext.import.password)))
                .child(row().w_full().child(text_field(&ui.mac, "import-mac", "MAC address, for Stalker (AA:BB:CC:DD:EE:FF)", |s| &mut s.ext.import.mac)))));
            rows.push(inset(row().w_full().gap(10.0).pt(2.0).child(preview_button(s)).child(close_button(s))));
        }
        "nuvio" | "tivimate" => {
            if on_tv() { rows.push(inset(small("Open this on your phone or computer; it syncs here"))); }
            else { rows.push(inset(small("Choose the backup file in the import window."))); }
            if src == "nuvio" {
                rows.push(setting("Include saved passwords and keys", Some("Unchecked: they are left out of the import"),
                    toggle("import-secrets", "Include saved passwords and keys", ui.include_secrets, |s, _| s.ext.import.include_secrets = !s.ext.import.include_secrets)));
            }
            rows.push(inset(row().w_full().gap(10.0).pt(2.0).child(close_button(s))));
        }
        _ => rows.push(inset(row().w_full().gap(10.0).pt(2.0).child(close_button(s)))),
    }
    if let Some(note) = &ui.note { rows.push(inset(small(note.clone()))); }
    rows
}

fn pick_source(s: &mut State, id: &str) {
    s.ext.import.source = id.to_string();
    s.ext.import.preview = None;
    s.ext.import.report = None;
    s.ext.import.note = None;
}

fn preview_button(s: &State) -> El {
    main_button("import-preview", if s.ext.import.busy { "Checking…" } else { "Preview" }, |s, _| {
        let body = s.ext.import.body();
        s.import_preview(body);
    })
}

fn result_rows(s: &State, p: &ImportPreview, rep: &ImportReport) -> Vec<El> {
    let mut rows = Vec::new();
    rows.push(inset(small("Imported")));
    let added = rep.added.as_object().map(|m| m.iter().filter_map(|(k, v)| v.as_u64().map(|n| format!("{k}: {n}"))).collect::<Vec<_>>().join(" · ")).unwrap_or_default();
    if !added.is_empty() { rows.push(inset(small(added))); }
    if rep.unchanged > 0 { rows.push(inset(small(format!("Already there: {}", rep.unchanged)))); }
    for f in &rep.failed {
        let (what, name, why) = (f["what"].as_str().unwrap_or("item"), f["name"].as_str().unwrap_or(""), f["why"].as_str().unwrap_or(""));
        rows.push(inset(label(format!("{what} {name} didn’t import: {why}"), if on_tv() { tv_metrics::SETTINGS_SUB } else { 12.5 }, 500.0, c(0xFF9A8A)).wrap()));
    }
    if let Some(note) = &s.ext.import.note { rows.push(inset(small(note.clone()))); }
    let mut go = row().w_full().gap(10.0).flex_wrap();
    if !rep.failed.is_empty() {
        let plan = p.plan.clone();
        go = go.child(main_button("import-retry", if s.ext.import.busy { "Retrying…" } else { "Retry failed" }, move |s, _| s.import_apply(&plan)));
    }
    let plan = p.plan.clone();
    go = go.child(button("import-cancel", "Cancel", move |s, _| s.import_cancel(&plan))).child(close_button(s));
    rows.push(inset(go));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Addon, AddonCatalog, Addons, DebridService, DebridStatus, ImportPreview, ImportSample};

    fn runtime() -> rune::Runtime<State> {
        let size = (1200.0, 2600.0);
        let app = rune::App::new(rune::AppSpec::without_init("t", size, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.dest = Dest::Settings;
        s.settings_page = Some(super::super::settings::Page::Sources);
        rune::Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0))
    }
    fn frames(rt: &mut rune::Runtime<State>, n: usize) { for _ in 0..n { rt.frame(1.0 / 60.0); } }
    fn has(rt: &rune::Runtime<State>, key: &str) -> bool { rt.elements().iter().any(|e| e.path.split('/').any(|k| k == key)) }
    fn says(rt: &rune::Runtime<State>, words: &str) -> bool { rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words))) }
    fn click(rt: &mut rune::Runtime<State>, key: &str) {
        let [x, y, w, h] = rt.presented(key).unwrap_or_else(|| panic!("positioned {key}")).0;
        rt.pointer_down(x + w / 2.0, y + h / 2.0); rt.frame(1.0 / 60.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0); rt.frame(1.0 / 60.0);
    }

    #[test]
    fn no_add_ons_says_so_and_there_are_no_rows_to_choose() {
        let mut rt = runtime();
        rt.state.addons = Some(Addons { addons: vec![], largest_gb: 0, catalogs: vec![] });
        frames(&mut rt, 10);
        assert!(says(&rt, "No add-ons yet"));
        assert!(!has(&rt, "open-addon-rows"), "no row checklist with no add-ons");
        // With one whose catalogs declare two rows, the checklist opens and names each row as the add-on and catalog.
        rt.state.addons = Some(Addons {
            addons: vec![Addon { id: "a".into(), name: "Lists".into(), host: "lists.example".into() }], largest_gb: 0,
            catalogs: vec![
                AddonCatalog { addon: "a".into(), id: "top".into(), name: "Top".into(), kind: "movie".into(), on: true },
                AddonCatalog { addon: "a".into(), id: "new".into(), name: "New".into(), kind: "series".into(), on: false },
            ],
        });
        frames(&mut rt, 10);
        assert!(has(&rt, "open-addon-rows"));
        click(&mut rt, "open-addon-rows");
        frames(&mut rt, 5);
        assert!(has(&rt, "addon-row-0") && has(&rt, "addon-row-1"));
        assert!(says(&rt, "Lists · Top") && says(&rt, "Lists · New"));
        // Choosing a row asks core to flip it with the documented keys.
        rt.update(|s, _| s.addon_note = Some("stale".into()));
        LAST_ROW.with(|l| *l.borrow_mut() = None);
        click(&mut rt, "addon-row-0");
        assert_eq!(last_row(), Some(("a".to_string(), "top".to_string(), "movie".to_string(), false)));
        assert_eq!(rt.state.addon_note, None, "the row press went through State::set_addon_row");
    }

    #[test]
    fn the_key_field_is_never_filled_from_a_status() {
        let mut rt = runtime();
        rt.state.ext.debrid = Some(DebridStatus { active: Some("torbox".into()), services: vec![
            DebridService { service: "torbox".into(), set: true },
            DebridService { service: "premiumize".into(), set: false },
            DebridService { service: "realdebrid".into(), set: false },
        ] });
        rt.state.ext.debrid_key = rune::TextEdit::new("").secure();
        frames(&mut rt, 10);
        assert!(says(&rt, "TorBox") && says(&rt, "Connected"));
        assert!(has(&rt, "debrid-remove-torbox") && !has(&rt, "debrid-key"), "a set service offers remove, not a field");
        // Opening a set key for another service starts with an empty field, not the previous key.
        rt.state.ext.debrid_key = rune::TextEdit::new("old-secret").secure();
        click(&mut rt, "debrid-set-premiumize");
        frames(&mut rt, 5);
        assert!(has(&rt, "debrid-key"));
        assert!(rt.state.ext.debrid_key.text.is_empty(), "the field starts empty");
        assert_eq!(rt.state.ext.debrid_service.as_deref(), Some("premiumize"));
        assert!(!says(&rt, "old-secret"), "an old key is never shown");
    }

    #[test]
    fn a_preview_that_cannot_be_applied_has_no_confirm_button() {
        let mut rt = runtime();
        rt.state.settings_form = Some("import");
        rt.state.ext.import.preview = Some(ImportPreview {
            plan: "p1".into(), source: "stremio".into(),
            summary: serde_json::json!({ "addons": 1, "playlists": 0, "saved": 0, "watched": 0, "progress": 0, "secrets": 0, "skipped": 0 }),
            warnings: vec!["One add-on wasn’t valid".into()],
            samples: vec![ImportSample { what: "addon".into(), name: "lists.example".into() }],
            apply: false,
        });
        frames(&mut rt, 10);
        assert!(says(&rt, "One add-on wasn’t valid") && says(&rt, "lists.example"));
        assert!(!has(&rt, "import-confirm"), "nothing to confirm when the preview can't be applied");
        assert!(has(&rt, "import-cancel"));
        // When core says it can be applied, Confirm is shown and asks core to apply the plan.
        rt.update(|s, _| s.ext.import.preview.as_mut().unwrap().apply = true);
        frames(&mut rt, 5);
        assert!(has(&rt, "import-confirm"));
        click(&mut rt, "import-confirm");
        assert!(rt.state.ext.import.busy && rt.state.ext.import.applying, "Confirm asked the plan to apply");
    }
}
