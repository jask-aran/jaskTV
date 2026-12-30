use super::*;
use crate::ui::on_tv;
use crate::{Playing, State};
use rune::{App, AppSpec, Key, Runtime};

type Rt = Runtime<State>;

fn frames(rt: &mut Rt, n: usize) { for _ in 0..n { rt.frame(1.0 / 60.0); } }
fn focused(rt: &Rt) -> String { rt.core().focused_key().unwrap_or_default().to_string() }
fn press(rt: &mut Rt, key: Key) { rt.key(key.clone().into()); rt.key_up(key.into()); frames(rt, 30); }
fn sent() -> Vec<(String, Value)> { SENT.take() }
fn get(rt: &mut Rt, cmd: Value) { rt.update(move |s, tx| receive(s, tx, cmd)); frames(rt, 30); }

fn runtime() -> Rt {
    TESTING.set(true);
    SENT.take();
    let size = if on_tv() { (960.0, 540.0) } else if crate::ui::phone_layout() { (412.0, 915.0) } else { (1440.0, 900.0) };
    let app = App::new(AppSpec::without_init("t", size, crate::ui::view));
    let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
    s.devices.focused = true;
    let mut rt = Runtime::new(s, crate::ui::view, size, rune::Env::new(true, 1.0));
    rt.hooks.on_key_capture = Some(crate::on_key);
    rt.hooks.on_key_up_capture = Some(crate::on_key_up);
    frames(&mut rt, 10);
    rt
}

/// Another device, as core lists it.
fn device(id: &str, name: &str, kind: &str, near: bool, presence: Value) -> Value { json!({ "id": id, "name": name, "kind": kind, "near": near, "lastSeen": now(), "presence": presence }) }
fn phone_and_tablet() -> Vec<Value> { vec![device("p1", "Jas’s phone", "phone", true, json!({ "askable": true })), device("t1", "Tablet", "tablet", false, json!({ "askable": true }))] }
fn telly(entry: Value) -> Vec<Value> { vec![device("tv", "Living room TV", "tv", true, json!({ "remote": true, "textEntry": entry }))] }
fn entry(field: &str, text: &str) -> Value { json!({ "title": "Search", "label": "Name", "secure": false, "field": field, "typed": false, "text": text }) }
fn question(ask: &str, secure: bool) -> Value { json!({ "type": "askText", "from": "tv", "name": "Living room TV", "label": "Playlist address", "field": "pl-url", "secure": secure, "text": "http", "ask": ask }) }

#[test]
fn only_devices_that_can_be_reached_are_offered() {
    let mut rows = phone_and_tablet();
    rows.extend([
        device("other-tv", "Bedroom TV", "tv", true, json!({ "askable": true, "textRemote": true, "remote": true })),
        device("cast", "Kitchen", "phone", true, json!({ "askable": true })),
        device("gone", "Old phone", "phone", false, Value::Null),
        device("no", "Work phone", "phone", true, json!({ "askable": false, "textRemote": true, "remote": true })),
        device("old", "Older app", "phone", true, json!({ "textRemote": true, "remote": true })),
        device("old-back", "Older app at the back", "phone", true, json!({ "textRemote": true, "remote": false })),
        device("pc", "Desk", "desktop", true, json!({ "askable": true, "holds": true })),
    ]);
    rows[3]["receiver"] = json!(true);
    let all = who_can(&rows);
    assert_eq!(all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["pc", "p1", "old", "t1"], "the open remote first, then this home");
    assert_eq!(all.iter().map(|t| t.asks).collect::<Vec<_>>(), [true, true, false, true]);
}

#[test]
fn the_tvs_keys_offer_devices_one_press_up() {
    if !on_tv() { return; }
    for field in ["fix-name", "search"] {
        let mut rt = runtime();
        rt.update(move |s, tx| if field == "search" { s.open_tv_search(tx) } else { s.open_tv_keyboard(field) });
        frames(&mut rt, 30);
        assert_eq!(focused(&rt), "kb-a");
        rt.update(|s, _| s.devices.typing.typists = who_can(&phone_and_tablet()));
        frames(&mut rt, 30);
        assert_eq!(focused(&rt), "kb-a", "{field}: they take nothing from the keys");
        let done = rt.presented("kb-done").expect("Done").0;
        assert!(done[1] + done[3] <= 540.0, "{field}: the keys are all on the screen {done:?}");
        press(&mut rt, Key::Up);
        assert!(focused(&rt).starts_with("tv-kb-on-"), "{field}: {}", focused(&rt));
        rt.update(|_, tx| tx.focus("tv-kb-on-p1", true));
        frames(&mut rt, 10);
        press(&mut rt, Key::Enter);
        let (to, c) = sent().pop().expect("asked");
        assert_eq!((to.as_str(), &c["type"], &c["field"], &c["secure"]), ("p1", &json!("askText"), &json!(field), &json!(false)));
        assert_eq!(pick(&rt.state).unwrap().how, How::Asked);
        assert_eq!(said(&mut rt.state).entry.unwrap().asked.as_deref(), Some("p1"));
        get(&mut rt, json!({ "type": "textAsked", "from": "p1", "ask": "another question", "how": "no" }));
        assert_eq!(pick(&rt.state).unwrap().how, How::Asked);
        get(&mut rt, json!({ "type": "textAsked", "from": "p1", "ask": c["ask"], "how": "no" }));
        assert_eq!(pick(&rt.state).unwrap().how, How::NotNow);
        // Another can be picked, and typing on the TV ends it.
        press(&mut rt, Key::Right);
        assert_eq!(focused(&rt), "tv-kb-on-t1");
        press(&mut rt, Key::Enter);
        assert_eq!(pick(&rt.state).unwrap().id, "t1");
        rt.update(|s, _| s.tv_keyboard_char('d'));
        let e = said(&mut rt.state).entry.unwrap();
        assert!(e.typed && e.asked.is_none() && pick(&rt.state).is_none());
    }
}

#[test]
fn a_question_nobody_answers_says_so_and_a_secure_one_sends_no_text() {
    if !on_tv() { return; }
    let mut rt = runtime();
    rt.update(|s, _| {
        s.open_tv_keyboard("pl-pass");
        s.pl_pass = rune::TextEdit::new("hunter2");
        s.devices.typing.typists = who_can(&phone_and_tablet());
        ask(s, "p1");
    });
    let sent = sent();
    assert!(sent.len() == 1 && !json!(sent).to_string().contains("hunter2") && sent[0].1["secure"] == true);
    let mut p = json!({});
    said(&mut rt.state).put_in(&mut p);
    assert!(!p.to_string().contains("hunter2") && p["textEntry"]["asked"] == "p1", "{p}");
    rt.update(|s, tx| { s.clock += ANSWERS_WITHIN + 1.0; poll(s, tx); });
    assert_eq!(pick(&rt.state).unwrap().how, How::Silent);
    // An older app has its remote opened.
    rt.update(|s, _| {
        s.devices.typing.typists = who_can(&[device("old", "Older app", "phone", true, json!({ "textRemote": true, "remote": true }))]);
        ask(s, "old");
    });
    assert_eq!(SENT.take()[0].1, json!({ "type": "openRemote" }));
}

#[test]
fn a_remote_that_is_open_on_the_tv_is_said_to_have_it() {
    if !on_tv() { return; }
    let mut rt = runtime();
    rt.update(|s, _| {
        s.open_tv_keyboard("fix-name");
        s.devices.typing.typists = who_can(&[device("p1", "Jas’s phone", "phone", true, json!({ "askable": true, "holds": true }))]);
    });
    frames(&mut rt, 30);
    assert!(rt.presented("tv-kb-held").is_some() && rt.presented("tv-kb-on-p1").is_none());
    press(&mut rt, Key::Up);
    assert!(!focused(&rt).contains("held"));
}

#[test]
fn text_from_elsewhere_fills_the_open_field_and_goes_on() {
    if !on_tv() { return; }
    let mut rt = runtime();
    rt.update(|s, _| s.open_tv_keyboard("fix-name"));
    get(&mut rt, json!({ "type": "text", "from": "p1", "field": "pl-url", "text": "wrong", "submit": true }));
    assert!(rt.state.tv_keys && rt.state.manage.name.text.is_empty(), "for another field");
    get(&mut rt, json!({ "type": "text", "from": "p1", "field": "fix-name", "text": "Dune", "submit": true }));
    assert!(!rt.state.tv_keys && rt.state.manage.name.text == "Dune");
    // An older phone only fills it in.
    rt.update(|s, _| s.open_tv_keyboard("fix-name"));
    get(&mut rt, json!({ "type": "text", "from": "p1", "field": "fix-name", "text": "Dune 2" }));
    assert!(rt.state.tv_keys && rt.state.manage.name.text == "Dune 2");
}

#[test]
fn an_open_remote_has_the_box_the_moment_it_opens() {
    if on_tv() { return; }
    let mut rt = runtime();
    let show_rows = |rt: &mut Rt, rows: Vec<Value>| { rt.update(move |s, tx| { s.devices.rows = Some(rows); look_for_box(s, tx); }); frames(rt, 30); };
    rt.update(|s, _| { show(s, None); s.devices.sample = true; s.devices.remote = Some("tv".into()); });
    show_rows(&mut rt, telly(Value::Null));
    assert!(rt.presented("remote-text-input").is_none());
    assert_eq!(said(&mut rt.state).remote_on.as_deref(), Some("tv"));
    show_rows(&mut rt, telly(entry("fix-name", "Dun")));
    assert_eq!((focused(&rt).as_str(), rt.state.devices.typing.draft.text.as_str()), ("remote-text-input", "Dun"));
    let (box_, ring) = (rt.presented("remote-text-input").unwrap().0, rt.presented("remote-key-19").unwrap().0);
    assert!(box_[1] < ring[1], "over the keys");
    // What is typed here isn't lost to the next look.
    rt.ime(rune::Ime::Commit("e".into()));
    frames(&mut rt, 2);
    show_rows(&mut rt, telly(entry("fix-name", "Dun")));
    assert_eq!(rt.state.devices.typing.draft.text, "Dune");
    press(&mut rt, Key::Enter);
    assert_eq!(sent().pop().unwrap(), ("tv".into(), json!({ "type": "text", "text": "Dune", "submit": true, "field": "fix-name" })));
    show_rows(&mut rt, telly(Value::Null));
    assert!(rt.presented("remote-text-input").is_none(), "gone with the field");
    // A secure one says nothing of what it holds.
    let mut te = entry("pl-pass", "hunter2");
    te["secure"] = json!(true);
    show_rows(&mut rt, telly(te));
    assert!(rt.state.devices.typing.draft.text.is_empty() && focused(&rt) == "remote-text-input");
    rt.update(|s, _| s.devices.focused = false);
    assert_eq!(said(&mut rt.state).remote_on, None, "left");
    rt.update(|s, _| { s.devices.focused = true; close(s); });
    assert_eq!(said(&mut rt.state).remote_on, None, "closed");
}

#[test]
fn the_one_picked_has_a_popup_until_the_field_closes() {
    let mut rt = runtime();
    get(&mut rt, question("1", false));
    if on_tv() { assert!(!rt.state.devices.asked_to_type() && sent().is_empty(), "a TV is no keyboard"); return; }
    assert_eq!(sent(), [("tv".to_string(), json!({ "type": "textAsked", "ask": "1", "how": "asked" }))]);
    assert_eq!(focused(&rt), "ask-text-input");
    assert_eq!(rt.state.devices.asked_edit().text, "http");
    get(&mut rt, json!({ "type": "askOver", "from": "another" }));
    assert!(rt.presented("ask-text").is_some());
    get(&mut rt, json!({ "type": "askOver", "from": "tv" }));
    assert!(rt.presented("ask-text").is_none() && !rt.state.devices.asked_to_type());
    // Filled in.
    get(&mut rt, question("2", false));
    SENT.take();
    rt.update(|s, _| *s.devices.asked_edit() = rune::TextEdit::new("http://a"));
    frames(&mut rt, 5);
    press(&mut rt, Key::Enter);
    assert_eq!(sent().pop().unwrap(), ("tv".into(), json!({ "type": "text", "text": "http://a", "submit": true, "field": "pl-url" })));
    // Back is Not now.
    get(&mut rt, question("3", true));
    assert!(rt.state.devices.asked_edit().text.is_empty(), "a secure one");
    SENT.take();
    press(&mut rt, Key::Escape);
    assert_eq!(sent(), [("tv".to_string(), json!({ "type": "textAsked", "ask": "3", "how": "no" }))]);
    assert!(!rt.state.devices.asked_to_type());
}

#[test]
fn the_popup_is_over_a_film_that_goes_on() {
    if on_tv() { return; }
    let mut rt = runtime();
    rt.update(|s, _| s.play(Playing { media_key: "movie|x|1".into(), title: "Pilot".into(), ..Default::default() }, vec![]));
    frames(&mut rt, 10);
    get(&mut rt, question("1", false));
    assert!(rt.state.play.is_some() && rt.presented("ask-text").is_some());
    assert_eq!(focused(&rt), "ask-text-input");
    rt.update(|s, _| not_now(s));
    frames(&mut rt, 30);
    assert!(rt.presented("ask-text").is_none());
    assert!(rt.state.play.is_some(), "the film goes on");
}

#[test]
fn a_notification_opens_the_remote_and_a_phone_at_the_back_says_if_it_can_be_asked() {
    if on_tv() { return; }
    let mut rt = runtime();
    get(&mut rt, question("1", false));
    rt.update(|s, tx| { s.open_notice("jasktv://open/type/tv", tx); });
    assert!(!rt.state.devices.asked_to_type() && rt.state.devices.remote.as_deref() == Some("tv"));
    assert!(said(&mut rt.state).askable);
    rt.update(|s, _| { s.devices.focused = false; s.prefs.notify.typing = false; });
    assert_eq!(said(&mut rt.state).askable, !crate::ui::phone_layout(), "Settings has it off: only a computer's window is left");
    rt.update(|s, _| s.prefs.notify.typing = true);
    assert!(said(&mut rt.state).askable);
}

#[test]
fn the_first_screen_has_the_popup_and_a_tvs_form_both_ways_to_type() {
    let mut rt = runtime();
    rt.update(|s, tx| { s.phone_form_at = 1e9; s.set_up(crate::ui::setup::Step::Playlist, tx); s.phone_form_asked = Some("xtream"); });
    frames(&mut rt, 30);
    if !on_tv() {
        get(&mut rt, question("1", false));
        assert_eq!(focused(&rt), "ask-text-input");
        return;
    }
    // The code to scan stands beside the form, and the devices over the keys that a field opens.
    rt.update(|s, _| {
        s.phone_form = Some(json!({ "open": true, "qr": vec!["10".repeat(17); 33] }));
        s.phone_form_tag = Some(("xtream", s.phone_form_gen));
    });
    frames(&mut rt, 30);
    assert!(rt.presented("setup-phone").is_some() && rt.presented("tv-kb-devices").is_none());
    rt.update(|s, _| { s.open_tv_keyboard("pl-url"); s.devices.typing.typists = who_can(&phone_and_tablet()); });
    frames(&mut rt, 30);
    assert!(rt.presented("tv-kb-on-p1").is_some() && focused(&rt) == "kb-a");
    get(&mut rt, json!({ "type": "text", "from": "p1", "field": "pl-url", "text": "http://a.example", "submit": true }));
    assert!(!rt.state.tv_keys && rt.state.pl_url.text == "http://a.example" && rt.presented("setup-phone").is_some(), "back on the form");
}
