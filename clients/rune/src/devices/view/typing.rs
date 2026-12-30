//! Typing for a TV, as it looks: who can, on the TV's keyboard; the box in a remote; and the popup on the device that was picked.
use super::*;
use crate::devices::typing::{self, How};
use crate::devices::{pick, typists};
use crate::components::glass_sheet;

/// Over the keys of a TV's keyboard: who can type instead. `wide`: the room there is, where the keys stand beside a search's results.
pub(crate) fn typists_row(s: &State, wide: Option<f32>) -> Option<El> {
    let all = typists(s);
    let small = wide.is_some();
    let (tall, size) = if small { (30.0, 11.5) } else { (tv_metrics::KB_TOGGLE_H, tv_metrics::CONTROL_LABEL) };
    // It has the box already: there's nothing to press.
    if let Some(t) = all.iter().find(|t| t.holds) {
        return Some(row().key("tv-kb-held").min_h(tall).max_w(wide.unwrap_or(560.0)).gap(9.0).items_center()
            .child(el().size(8.0, 8.0).radius(4.0).fill(c(0x7BD88F))).child(icon(t.glyph, size + 3.0).color(Color::WHITE))
            .child(label(crate::tf!("devices.typeOn", "device" => &t.name), size, 600.0, Color::WHITE).wrap().shrink()));
    }
    if all.is_empty() { return None; }
    let chips = all.iter().take(if small { 3 } else { 4 }).map(|t| {
        let how = pick(s).filter(|p| p.id == t.id).map(|p| p.how);
        let words = match how { None => t.name.clone(), Some(How::Asked) => crate::tf!("devices.askedDevice", "name" => &t.name), Some(How::NotNow) => crate::tf!("devices.notNowDevice", "name" => &t.name), Some(How::Silent) => crate::tf!("devices.deviceSilent", "name" => &t.name) };
        let id = t.id.clone();
        let name = crate::tf!("devices.typeOn", "device" => &t.name);
        row().key(format!("tv-kb-on-{}", crate::enc(&t.id))).min_h(tall).max_w(wide.unwrap_or(260.0)).px(if small { 9.0 } else { 14.0 }).gap(if small { 6.0 } else { 9.0 }).radius(if small { 9.0 } else { 12.0 }).items_center()
            .fill(white(if how == Some(How::Asked) { 0.3 } else { 0.14 })).border(1.0, white(0.18)).hover_fill(white(0.26)).cursor(Cursor::Pointer).label(name).tv()
            .on_press(move |s: &mut State| typing::ask(s, &id))
            .child(icon(t.glyph, size + 3.0).color(Color::WHITE)).child(label(words, size, 600.0, Color::WHITE).wrap().shrink())
    });
    let word = label(crate::t!("Type on"), if small { 11.0 } else { tv_metrics::BODY }, 500.0, white(0.6));
    Some(match wide {
        Some(w) => col().key("tv-kb-devices").w(w).gap(4.0).child(word).child(row().w_full().gap(5.0).flex_wrap().children(chips)),
        None => row().key("tv-kb-devices").w_full().gap(9.0).items_center().flex_wrap().child(word).children(chips),
    })
}

fn field(input: El) -> El {
    row().grow(1.0).shrink().min_w(0.0).h(46.0).radius(12.0).px(14.0).items_center().fill(black(0.45)).gradient(white(0.07), black(0.14)).border_gradient(1.0, white(0.28), white(0.14)).child(input)
}

fn input(edit: &rune::TextEdit, key: &'static str, hint: &str, secure: bool, pick: fn(&mut State) -> &mut rune::TextEdit) -> El {
    // A text field is its own focus stop, so no `.tv()`: that presses on Return, which is this field's own.
    let e = text_input(edit, TextStyle::new(16.0, 400.0)).key(key).label(hint.to_string()).placeholder(hint.to_string(), white(0.42)).color(Color::WHITE)
        .grow(1.0).shrink().min_w(0.0).no_focus_ring().max_len(typing::MOST).on_edit(pick);
    if secure { e.secure() } else { e }
}

/// In a remote: the box its device has open. Once it was filled in from here, a key to fill it in again.
pub(super) fn remote_box(s: &State, p: &Value) -> Option<El> {
    let te = p.get("textEntry").filter(|v| v.is_object())?;
    let hint = te["label"].as_str().unwrap_or(crate::t!("Text"));
    let t = &s.devices.typing;
    if t.filled {
        return Some(row().key("remote-text-entry").w_full().justify_center().child(remote::chip(crate::t!("Type again"), |s, tx| {
            s.devices.typing.filled = false;
            tx.focus_when_shown("remote-text-input", true);
        }).key("remote-text-again")));
    }
    Some(row().key("remote-text-entry").w_full().gap(8.0).items_center()
        .child(field(input(&t.draft, "remote-text-input", hint, te["secure"] == true, |s| &mut s.devices.typing.draft).on_submit(|s: &mut State, _: &mut Tx| typing::send_box(s))))
        .child(remote::chip(crate::t!("Send"), |s, _| typing::send_box(s)).key("remote-text-send")))
}

/// Someone at a TV picked this device. Over whatever is on, which goes on. High up: a phone's keyboard has the lower half.
pub(crate) fn popup(s: &State, w: f32) -> Option<El> {
    let a = s.devices.typing.asked.as_ref()?;
    let phone = phone_layout();
    let title = if a.name.is_empty() { crate::t!("Type for your TV").to_string() } else { crate::tf!("devices.typeFor", "device" => &a.name) };
    let act = |key: &'static str, word: &str, strong: bool, press: fn(&mut State)| {
        el().key(key).h(if phone { crate::ui::TOUCH } else { 38.0 }).grow(1.0).radius(crate::ui::TOUCH / 2.0).center().fill(if strong { Color::WHITE } else { white(0.13) }).hover_fill(if strong { white(0.86) } else { white(0.22) })
            .cursor(Cursor::Pointer).tv().tv_inner_ring().on_press(move |s: &mut State| press(s)).label(word.to_string()).child(label(word, 14.0, 600.0, if strong { Color::BLACK } else { Color::WHITE }))
    };
    let card = col().key("ask-text").w((w - 32.0).min(400.0)).padding(20.0).gap(14.0).radius(24.0);
    // Over a film glass would blur every frame of it.
    let card = if s.play.is_some() { player_panel(card).fill(c(0x2A2A2C)).instant_entrances() } else { glass_sheet(card, 32.0, 0.6) };
    let card = card
        .child(col().gap(3.0).child(label(title.clone(), 17.0, 600.0, Color::WHITE).wrap()).child(label(a.label.clone(), 13.0, 400.0, white(0.62)).wrap()))
        .child(row().w_full().child(field(input(&a.edit, "ask-text-input", &a.label, a.secure, |s| s.devices.asked_edit()).on_submit(|s: &mut State, _: &mut Tx| typing::send_asked(s)))))
        .children(a.note.map(|n| label(n, 13.0, 400.0, white(0.8)).wrap()))
        .child(row().w_full().gap(10.0).child(act("ask-text-no", crate::t!("Not now"), false, typing::not_now)).child(act("ask-text-send", crate::t!("Send"), true, typing::send_asked)))
        .role("dialog").label(title).modal(true, typing::not_now).directional_focus().on_background_press(|_: &mut State| {});
    Some(col().key("ask-text-scrim").instant_entrances().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).items_center().pt(crate::ui::status_bar() + if phone { 24.0 } else { 90.0 }).fill(black(0.35)).child(card))
}
