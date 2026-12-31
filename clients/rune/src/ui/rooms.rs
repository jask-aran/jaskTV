//! Watch together on the screen. It begins in the devices popover (`popover_part`: start a room, or join with a code).
//! Once a room is on, the player gives it a part of its window (`side`), and the picture has the rest: beside it on a
//! computer, a TV and a phone on its side, under it on a phone held upright. Put away, one bubble over the picture says what
//! happens there. On a page the same column is a panel over it (`room_layer`). Core's room is in rooms.rs; this file only
//! draws and presses.

use super::*;
use crate::rooms::{Snapshot, View};
use crate::rooms::{self, Own, Stage};
use rune::ScrollSpec;
#[cfg(test)]
use rune::Cx;

/// The words on the title page's Watch together pill, and whether a room is open: shared with the page's room estimate.
pub(super) fn title_words(s: &State) -> (String, bool) {
    let _ = s;
    rooms::with_snapshot(|snap| {
        let words = if snap.open && !snap.code.is_empty() { format!("Room · {}", snap.code) } else { "Watch together".into() };
        (words, snap.open)
    })
}

/// The title page's Watch together pill. It opens the devices popover, or the room, without asking core anything.
pub(crate) fn title_button(s: &State) -> El {
    let (words, open) = title_words(s);
    let est = 70.0 + words.chars().count() as f32 * 9.0;
    let base = super::title_action(s, "watch-together", &words, &icons::PEOPLE, open)
        .on_press(|s: &mut State, tx: &mut Tx| open_room(s, tx, "watch-together"));
    super::title_growth_slot(s, "watch-together", est.min(if on_tv() { 230.0 } else { 260.0 }), base)
}

const JOIN_GLYPH: &'static rune::Icon = &icons::ENTER;
const SHARE_GLYPH: &'static rune::Icon = &icons::SHARE;
const SEND_GLYPH: &'static rune::Icon = &icons::SEND;
const COPY_GLYPH: &'static rune::Icon = &icons::COPY;
const RETRY_GLYPH: &'static rune::Icon = &icons::RETRY;
const GOLD: u32 = 0xF5C518;

/// Copy code has a tick only once it was copied.
fn copy_glyph(copied: bool) -> &'static rune::Icon { if copied { &icons::CHECK } else { COPY_GLYPH } }

/// To the room: its column where one is on, else to where one begins, in the devices popover.
pub(crate) fn open_room(s: &mut State, tx: &mut Tx, from: &'static str) {
    if rooms::in_room(s) {
        rooms::show_side(s, true);
        // Beside a film it is simply there; a remote goes into it, and on a page it lies over that.
        if s.play.is_none() || on_tv() {
            rooms::open(s);
            rooms::opened_from(from);
        }
        if on_tv() || tx.focus_visible() { tx.focus_when_shown("room-react-heart", true); }
        return;
    }
    #[cfg(linked)]
    {
        if !s.devices.open { crate::devices::show(s, None); s.devices.over_button = s.play.is_some(); }
        if on_tv() || tx.focus_visible() { tx.focus_when_shown("room-start", true); }
    }
}

// ---- Where one begins: a part of the devices popover.

fn small_text() -> f32 { if on_tv() { tv_metrics::BODY } else if phone_layout() { 14.0 } else { 13.0 } }
fn faint_text() -> f32 { if on_tv() { tv_metrics::CAPTION } else if phone_layout() { 12.5 } else { 11.5 } }
fn button_h() -> f32 { if on_tv() { tv_metrics::TITLE_PILL_H } else if phone_layout() { TOUCH } else { 34.0 } }

/// Watch together in the devices popover: begin or join a room, how that goes, or the way to the room that is on.
pub(crate) fn popover_part(s: &State) -> El {
    rooms::with_room(|u| {
        let stage = rooms::stage_of(u);
        let snap = &u.snapshot;
        let mut out = col().key("devices-together").w_full().px(10.0).pt(2.0).pb(6.0).gap(9.0);
        let head = row().w_full().items_center().gap(8.0).child(icon(&icons::PEOPLE, 16.0).color(white(0.9)))
            .child(label(crate::t!("Watch together"), small_text(), 600.0, white(0.95)).grow(1.0).shrink().truncate());
        if stage == Stage::InRoom {
            let n = snap.view.as_ref().map_or(0, |v| v.members.iter().filter(|m| m.here).count());
            return out.child(head.child(label(format!("{n} here"), faint_text(), 500.0, white(0.6)))
                .child(small_button("devices-room", "Open", &icons::CHAT, false, |s, tx| {
                    open_room(s, tx, "devices-room");
                    #[cfg(linked)]
                    crate::devices::close(s);
                })));
        }
        out = out.child(head);
        if let Some(note) = &u.notice { out = out.child(label(note.clone(), faint_text(), 500.0, c(0xFFB4A8)).wrap().w_full().key("room-notice")); }
        let state = |words: &str| label(words.to_string(), small_text(), 500.0, white(0.85)).key("room-state").wrap().w_full();
        let leave = |words: &str| small_button("room-leave", words, &icons::CLOSE, false, |s, tx| rooms::leave_room(s, tx));
        match stage {
            Stage::Off | Stage::InRoom => out.child(row().w_full().gap(8.0)
                .child(small_button("room-start", "Start a room", &icons::PLUS, false, |s, tx| rooms::start_room(s, tx)).grow(1.0))
                .child(small_button("room-join-open", "Join with a code", JOIN_GLYPH, false, |s, tx| rooms::show_join(s, tx)).grow(1.0))),
            Stage::Join => out.child(join_form(s)),
            Stage::Starting => out.child(state("Starting a room…")),
            Stage::Waiting => out.child(state("Waiting for the host to let you in.")).child(row().child(leave("Cancel"))),
            Stage::Connecting => out.child(state("Joining the room…")).child(row().child(leave("Cancel"))),
            Stage::Reconnecting => out.child(state(snap.error.as_deref().unwrap_or("Reconnecting to the host…"))).child(row().child(leave("Leave room"))),
            Stage::Refused => out.child(state(snap.error.as_deref().or(snap.refusal.as_deref()).unwrap_or("The host didn't let you in."))).child(row().child(leave("OK"))),
            Stage::Failed => {
                let code = snap.code.clone();
                let mut does = row().gap(8.0);
                if !code.is_empty() {
                    does = does.child(small_button("room-retry", "Try again", RETRY_GLYPH, false, move |s, tx| {
                        s.room_code_edit = rune::TextEdit::new(&code);
                        rooms::join_room(s, tx);
                    }));
                }
                out.child(state(snap.error.as_deref().unwrap_or("Couldn't join the room."))).child(does.child(leave("OK")))
            }
            Stage::Ended => out.child(state(if snap.role == "host" { "You ended the room." } else { "Host ended the room." })).child(row().child(leave("OK"))),
        }
    })
}

fn join_form(s: &State) -> El {
    // A remote can't type into an inline field: on a TV, OK opens the TV keyboard for the room code, as every other field does.
    let code = s.room_code_edit.text.as_str();
    let field: El = if on_tv() {
        row().key("room-code-input").label("Room code").grow(1.0).shrink().min_w(0.0).h(button_h()).items_center().cursor(Cursor::Pointer)
            .help("Edit with the on-screen keyboard").tv()
            .on_press(|s: &mut State| s.open_tv_keyboard("room-code-input"))
            .child(label(if code.is_empty() { "ABCD23".to_string() } else { code.to_string() }, 15.0, 600.0,
                if code.is_empty() { white(0.35) } else { Color::WHITE }).truncate().grow(1.0).shrink())
            .child(icon(&icons::PENCIL, 14.5).color(white(0.55)))
    } else {
        text_input(&s.room_code_edit, TextStyle::new(15.0, 600.0))
            .key("room-code-input").label("Room code").placeholder("ABCD23", white(0.35)).color(Color::WHITE).autofocus()
            .single_line().max_len(16).grow(1.0).shrink().min_w(0.0).on_edit(|s: &mut State| &mut s.room_code_edit)
            .on_submit(|s: &mut State, tx: &mut Tx| rooms::join_room(s, tx))
    };
    row().w_full().gap(8.0).items_center()
        .child(row().grow(1.0).shrink().min_w(0.0).h(button_h()).px(12.0).radius(10.0).items_center().fill(white(0.09)).child(field))
        .child(small_button("room-join", "Join", JOIN_GLYPH, true, |s, tx| rooms::join_room(s, tx)))
        .child(round("room-join-back", "Back", &icons::CLOSE, false, |s, tx| rooms::show_join_off(s, tx)))
}

/// A button as tall as the popover's others.
fn small_button(key: &str, words: &str, glyph: &'static rune::Icon, strong: bool, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let h = button_h();
    let (fill, over, ink) = if strong { (Color::WHITE, white(0.86), Color::BLACK) } else { (white(0.12), white(0.22), Color::WHITE) };
    row().key(key.to_string()).h(h).px(12.0).gap(6.0).radius(h / 2.0).items_center().justify_center().fill(fill).hover_fill(over).cursor(Cursor::Pointer)
        .focusable(true).press_on_return().tv().tv_inner_ring().label(words.to_string())
        .on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
        .child(icon(glyph, small_text() + 2.0).color(ink)).child(label(words.to_string(), small_text(), 600.0, ink).truncate().shrink())
}

/// A small round button with a picture alone. `lit`: what it opens is open.
fn round(key: &str, words: &str, glyph: &'static rune::Icon, lit: bool, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let size = if on_tv() { 30.0 } else if phone_layout() { 40.0 } else { 32.0 };
    el().key(key.to_string()).size(size, size).radius(size / 2.0).center().fill(white(if lit { 0.2 } else { 0.0 })).hover_fill(white(0.13)).cursor(Cursor::Pointer)
        .label(words.to_string()).help(words.to_string()).focusable(true).press_on_return().tv().focus_fill(white(0.18))
        .on_press(move |s: &mut State, tx: &mut Tx| press(s, tx)).child(icon(glyph, size * 0.5).color(white(if lit { 1.0 } else { 0.78 })))
}

// ---- The room itself: one column, beside the film or over a page.

/// How much of the player's window the picture keeps while the room is beside it (or, on a phone held upright, over it).
pub(crate) fn picture_room(s: &State, w: f32, h: f32) -> Option<[f32; 2]> {
    if !rooms::beside(s) { return None; }
    if upright(w, h) { return Some([w, (w * 9.0 / 16.0 + 70.0).min(h * 0.5).round()]); }
    let side = if on_tv() { (w * 0.27).clamp(230.0, 270.0) } else if phone_layout() { (w * 0.34).clamp(230.0, 300.0) } else { (w * 0.24).clamp(300.0, 372.0) };
    Some([(w - side).round(), h])
}

fn upright(w: f32, h: f32) -> bool { phone_layout() && !on_tv() && h > w }

/// The room in the part of the player's window that the picture gave up.
pub(crate) fn side(s: &State, w: f32, h: f32, safe: [f32; 4]) -> Option<El> {
    let [pw, ph] = picture_room(s, w, h)?;
    #[cfg(test)]
    ROOM_LAYERS.with(|c| c.set(c.get() + 1));
    let under = upright(w, h);
    // The window's own buttons are at the top of it on a computer.
    let top = if under { 4.0 } else if desktop_layout() && !WINDOW_FULL.load(std::sync::atomic::Ordering::Relaxed) { 38.0 } else { safe[0].max(8.0) };
    let panel = el().key("room-panel").fill(c(0x111113)).role("region").label("Watch together").directional_focus();
    let panel = if under { panel.pin(Some(0.0), Some(ph), None, None).size(w, h - ph) } else { panel.pin(Some(pw), Some(0.0), None, None).size(w - pw, h) };
    let panel = if on_tv() && rooms::is_open(s) { panel.tv_scope() } else { panel };
    Some(panel.child(column(s, top, if under { 0.0 } else { safe[1] }, safe[2])))
}

/// The room over a page, when it was asked for there. None when it wasn't, and beside a film.
pub(crate) fn room_layer(s: &State, w: f32, h: f32) -> Option<El> {
    if !rooms::is_open(s) || !rooms::in_room(s) || s.play.is_some() && !s.small { return None; }
    let phone = phone_layout() && !on_tv();
    let panel = col().key("room-panel").w(if phone { w } else if on_tv() { 340.0 } else { 372.0 }).fill(c(0x141312)).border(1.0, white(0.12));
    let panel = if phone { panel.h((h * 0.8).max(260.0)).radius(24.0).pin(Some(0.0), None, Some(0.0), Some(0.0)) } else { panel.h(h).pin(None, Some(0.0), Some(0.0), Some(0.0)) };
    let top = if desktop_layout() && !WINDOW_FULL.load(std::sync::atomic::Ordering::Relaxed) { 38.0 } else { 10.0 };
    let panel = glass_sheet(panel, 36.0, 0.58).tv_scope().role("dialog").label("Watch together").modal(true, rooms::close)
        .on_background_press(|_: &mut State| {}).directional_focus().child(column(s, top, 0.0, 0.0));
    Some(el().key("room-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).w_full().h_full()
        .child(el().key("room-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.36)).on_press(|s: &mut State| rooms::close(s)))
        .child(panel))
}

/// Who is here, what they say, and the way to say something. The host's switches are folded away behind one button.
fn column(s: &State, top: f32, right: f32, foot: f32) -> El {
    rooms::with_room(|u| {
        let snap = &u.snapshot;
        let tv = on_tv();
        let pad = if tv { 10.0 } else { 14.0 };
        let mut out = col().key("room-body").w_full().h_full().min_h(0.0).pt(top).pr(right).pb(foot + if tv { 10.0 } else { 12.0 }).gap(if tv { 7.0 } else { 9.0 });
        let Some(v) = &snap.view else { return out };
        let copied = u.copied_at.is_some_and(|at| s.clock - at < 2.0);
        let state = if v.playback.media.as_ref().is_some_and(|m| m.kind == "live") { format!("Shared live · {}", v.title) } else { rooms::actor_line(v) };
        out = out.child(row().w_full().pl(pad).pr(pad - 6.0).items_center().gap(2.0)
            .child(col().grow(1.0).shrink().min_w(0.0).gap(1.0)
                .child(label("Watch together", if tv { tv_metrics::CONTROL_LABEL } else { 15.0 }, 700.0, Color::WHITE).truncate())
                .child(label(state, faint_text(), 400.0, white(0.55)).truncate().key("room-actor")))
            .child(round("room-share-code", if copied { "Invite copied" } else { "Copy an invite" }, if copied { &icons::CHECK } else { SHARE_GLYPH }, false, |s, tx| copy_code(s, tx, true)))
            .child(round("room-settings", if snap.role == "host" { "Host’s controls" } else { "The room" }, &icons::GEAR, u.settings, |_, _| rooms::fold_settings()))
            .child(round("room-close", "Hide", &icons::CLOSE, false, |s, tx| {
                if s.play.is_some() { rooms::show_side(s, false); }
                rooms::close_sheet(s, tx);
            })));
        out = out.child(people(v, snap, pad));
        if u.settings { out = out.child(settings(s, u, v, copied, pad)); }
        let mut told = col().w_full().px(pad).gap(6.0);
        let mut any = false;
        let mut tell = |e: El| { let t = std::mem::replace(&mut told, col()); told = t.child(e); any = true; };
        if let Some(note) = &u.notice { tell(label(note.clone(), small_text(), 500.0, c(0xFFB4A8)).wrap().w_full().key("room-notice")); }
        if !rooms::may_control(snap) {
            tell(row().key("room-locked").w_full().items_center().gap(6.0).child(icon(&icons::LOCK, 13.0).color(c(GOLD)))
                .child(label(format!("Only {} can control", rooms::host_name(v)), faint_text(), 500.0, c(GOLD)).truncate().shrink()));
        }
        // This device's copy against the room's: another version nudged in time, missing, or the host's stream.
        match rooms::situation_in(u, s) {
            Own::OtherVersion(words) => tell(notice_row(&words, c(GOLD))),
            // Only a room that says this device has no copy may call it missing; another open title is not a missing source.
            Own::Missing if has_none(snap) => tell(notice_row("Not in your sources. Stay in the room?", c(GOLD))),
            Own::HostStream => tell(notice_row("Watching the host's stream.", white(0.8))),
            _ => {}
        }
        for k in snap.knocks.iter().filter(|_| snap.role == "host") {
            let (yes, no) = (k.ask.clone(), k.ask.clone());
            let name = if k.from.name.is_empty() { "Someone" } else { k.from.name.as_str() };
            tell(row().key(format!("room-knock-{}", k.ask)).w_full().items_center().gap(6.0).pl(10.0).pr(5.0).py(5.0).radius(12.0).fill(white(0.08))
                .child(label(format!("{name} wants to join"), small_text(), 600.0, Color::WHITE).truncate().grow(1.0).shrink())
                .child(round(&format!("room-deny-{}", k.ask), &format!("Don’t let {name} in"), &icons::CLOSE, false, move |s, tx| rooms::answer_knock(s, &no, false, tx)))
                .child(small_button(&format!("room-allow-{}", k.ask), "Let in", &icons::CHECK, true, move |s, tx| rooms::answer_knock(s, &yes, true, tx))));
        }
        if any { out = out.child(told); }
        out.child(chat(s, u, copied, pad)).child(say(s, pad))
    })
}

fn copy_code(s: &mut State, tx: &mut Tx, invite: bool) {
    let code = rooms::with_snapshot(|snap| snap.code.clone());
    tx.copy(if invite { rooms::invite_text(&code) } else { code });
    // It says so for two seconds; rooms::poll clears it as the page's clock moves.
    rooms::mark_copied(s);
}

/// Whether the room says this device has no copy of its title (`none` is the reported lack of a copy).
fn has_none(snap: &Snapshot) -> bool {
    snap.view.as_ref().and_then(|v| v.members.iter().find(|m| m.id == snap.you)).is_some_and(|m| m.has.as_str() == "none")
}

fn notice_row(words: &str, ink: Color) -> El {
    row().key("room-version").w_full().gap(6.0).child(icon(&icons::INFO, 13.0).color(ink))
        .child(label(words.to_string(), faint_text(), 500.0, ink).wrap().grow(1.0).shrink())
}

/// Each of them keeps one colour, in the row at the top and over what they say.
fn colour_of(name: &str) -> Color {
    const HUES: [u32; 8] = [0x7CB7FF, 0xFF9E80, 0x8FD694, 0xD7A6FF, 0xFFD166, 0x6FD6D0, 0xFF8FB1, 0xB8C0FF];
    c(HUES[name.bytes().fold(7usize, |n, b| n.wrapping_mul(31).wrapping_add(b as usize)) % HUES.len()])
}

fn people(v: &View, snap: &Snapshot, pad: f32) -> El {
    let mut list = row().key("room-members").w_full().px(pad).gap(5.0).flex_wrap();
    for m in &v.members {
        let mut words = if m.id == snap.you { format!("{} (you)", m.name) } else { m.name.clone() };
        let about = if !m.here { "Reconnecting" } else if m.has == "none" { rooms::has_word(&m.has) } else { "" };
        if !about.is_empty() { words = format!("{words} · {about}"); }
        let first: String = m.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into());
        let face = el().size(18.0, 18.0).radius(9.0).center().fill(colour_of(&m.name)).child(label(first, 10.0, 800.0, Color::BLACK));
        list = list.child(row().key(format!("room-member-{}", m.id)).h(26.0).pl(4.0).pr(10.0).gap(6.0).radius(13.0).items_center().shrink()
            .fill(white(0.07)).opacity(if m.here { 1.0 } else { 0.55 }).help(if m.host { format!("{}, the host", m.name) } else { m.name.clone() })
            .child(face).child(label(words, faint_text(), 500.0, white(0.88)).truncate().shrink())
            .children(m.host.then(|| label("Host", faint_text() - 1.5, 700.0, c(GOLD)))));
    }
    list
}

/// The code, the host's switches, and the way out.
fn settings(s: &State, u: &rooms::Ui, v: &View, copied: bool, pad: f32) -> El {
    let snap = &u.snapshot;
    let host = snap.role == "host";
    let mut card = col().key("room-host").w_full().py(4.0).radius(14.0).fill(white(0.06));
    card = card.child(line("room-copy", "Room code", |s, tx| copy_code(s, tx, false))
        .child(label(snap.code.clone(), small_text(), 700.0, Color::WHITE).key("room-code")).child(icon(copy_glyph(copied), 14.0).color(white(0.6))));
    if host {
        let (only, sharing) = (v.host_only, v.sharing.on);
        card = card.child(line("room-host-only", "Only I can control playback", move |s, _| rooms::set_host_only(s, !only)).child(switch(only)))
            .child(line("room-share", "Send my stream", move |s, _| rooms::set_sharing(s, !sharing)).child(switch(sharing)));
        if let Some(share) = snap.share.as_ref().filter(|x| (sharing || x.on) && (x.watching > 0 || !x.words.is_empty())) {
            let words = if share.watching > 0 { format!("Sending to {} guest{} · {}", share.watching, if share.watching == 1 { "" } else { "s" }, share.words) } else { share.words.clone() };
            card = card.child(label(words, faint_text(), 400.0, white(0.6)).wrap().px(12.0).pb(6.0).key("room-share-words"));
        }
        if s.play.as_ref().is_some_and(|p| p.is_live()) { card = card.child(line("room-live-share", "Send this live to the room", |s, tx| rooms::share_live(s, tx)).child(icon(&icons::LIVE, 15.0).color(white(0.6)))); }
    } else if v.sharing.on {
        let has_own = matches!(rooms::situation_in(u, s), Own::Own | Own::OtherVersion(_));
        if rooms::host_stream_playable() && has_own && snap.media.as_ref().is_some_and(|m| !m.url.is_empty()) {
            card = card.child(line("room-watch-host", "Watch the host's stream", |s, _| rooms::watch_host_stream(s)).child(icon(&icons::LIVE, 15.0).color(white(0.6))));
        }
        if let Some(share) = snap.share.as_ref().filter(|x| !x.words.is_empty()) { card = card.child(label(share.words.clone(), faint_text(), 400.0, white(0.6)).wrap().px(12.0).pb(6.0).key("room-sharing")); }
    }
    let words = if host { "End room for everyone" } else { "Leave room" };
    card = card.child(row().key("room-leave").w_full().h(row_h()).px(12.0).items_center().radius(10.0).cursor(Cursor::Pointer).hover_fill(white(0.08))
        .focusable(true).press_on_return().tv().tv_inner_ring().label(words).on_press(|s: &mut State, tx: &mut Tx| rooms::leave_room(s, tx))
        .child(label(words, small_text(), 600.0, c(0xFF8A80)).truncate()));
    el().w_full().px(pad).child(card)
}

fn row_h() -> f32 { if on_tv() { tv_metrics::CTX_ROW_H } else if phone_layout() { TOUCH } else { 36.0 } }

fn line(key: &str, name: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row().key(key.to_string()).w_full().h(row_h()).px(12.0).gap(8.0).radius(10.0).items_center().cursor(Cursor::Pointer).hover_fill(white(0.08))
        .focusable(true).press_on_return().tv().tv_inner_ring().focus_fill(white(0.12)).label(name.to_string()).on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
        .child(label(name.to_string(), small_text(), 500.0, white(0.9)).truncate().grow(1.0).shrink())
}

fn switch(on: bool) -> El {
    row().size(30.0, 18.0).radius(9.0).px(2.0).items_center().fill(if on { c(GOLD) } else { white(0.2) }).label(if on { "On" } else { "Off" })
        .children(on.then(|| el().grow(1.0))).child(el().size(14.0, 14.0).radius(7.0).fill(if on { Color::BLACK } else { Color::WHITE }))
}

/// Everything said, and between it who reacted, paused and jumped. It has all the room that is left, newest at the foot.
fn chat(s: &State, u: &rooms::Ui, copied: bool, pad: f32) -> El {
    let snap = &u.snapshot;
    let _ = s;
    let alone = snap.view.as_ref().is_some_and(|v| v.members.len() < 2);
    if snap.chat.is_empty() && alone {
        // Nobody to talk to yet: what brings them.
        return col().key("room-alone").w_full().grow(1.0).min_h(0.0).shrink().center().gap(4.0).px(pad)
            .child(label("Invite with this code", faint_text(), 500.0, white(0.55)))
            .child(label(snap.code.clone(), if on_tv() { 24.0 } else { 30.0 }, 800.0, Color::WHITE))
            .child(el().h(6.0)).child(small_button("room-invite", if copied { "Copied" } else { "Copy an invite" }, copy_glyph(copied), false, |s, tx| copy_code(s, tx, true)));
    }
    let mut list = col().key("room-chat-list").w_full().grow(1.0).min_h(0.0).shrink().px(pad).scroll(ScrollSpec::stick_bottom()).scroll_edge_fade(14.0)
        .child(el().grow(1.0));
    let lines = &snap.chat[snap.chat.len().saturating_sub(100)..];
    let mut feed = u.feed.iter().peekable();
    let mut last = "";
    let event = |list: El, e: &rooms::Event, n: usize| -> El {
        if e.reaction {
            list.child(row().key(format!("room-event-{n}")).w_full().pt(8.0).gap(7.0).items_center()
                .child(label(e.name.clone(), faint_text(), 600.0, colour_of(&e.name)).truncate().shrink()).child(label(e.what.clone(), if on_tv() { 18.0 } else { 22.0 }, 400.0, Color::WHITE)))
        } else {
            list.child(label(format!("{} {}", e.name, e.what), faint_text(), 400.0, white(0.42)).truncate().w_full().pt(8.0).key(format!("room-event-{n}")))
        }
    };
    let mut n = 0;
    let first = lines.first().map_or(i64::MIN, |l| l.at);
    while let Some(e) = feed.next_if(|e| e.after < first) { list = event(list, e, n); n += 1; }
    for (i, l) in lines.iter().enumerate() {
        let name = if l.name.is_empty() { "Someone" } else { l.name.as_str() };
        if last != name { list = list.child(label(name.to_string(), faint_text(), 600.0, colour_of(name)).truncate().w_full().pt(9.0)); }
        last = name;
        list = list.child(label(l.text.clone(), if on_tv() { tv_metrics::BODY } else { 14.0 }, 400.0, white(0.94)).wrap().w_full().pt(2.0).key(format!("room-chat-{i}")));
        while let Some(e) = feed.next_if(|e| e.after <= l.at) { list = event(list, e, n); n += 1; last = ""; }
    }
    for e in feed { list = event(list, e, n); n += 1; }
    if lines.is_empty() && n == 0 { list = list.child(label("Say hello. Messages go when the room ends.", faint_text(), 400.0, white(0.42)).wrap().w_full().key("room-chat-empty")); }
    list
}

/// The reactions, and the box to write in. A TV has a few ready words: its people write on a phone in the room.
fn say(s: &State, pad: f32) -> El {
    let tv = on_tv();
    let size = if tv { 32.0 } else if phone_layout() { 40.0 } else { 36.0 };
    let mut faces = row().key("room-reactions").w_full().justify_between();
    for what in rooms::REACTIONS {
        let words = rooms::react_words(what);
        faces = faces.child(el().key(format!("room-react-{what}")).size(size, size).radius(size / 2.0).center().hover_fill(white(0.14)).cursor(Cursor::Pointer)
            .focusable(true).press_on_return().tv().focus_fill(white(0.20)).label(words).help(words)
            .on_press(move |s: &mut State| rooms::react(s, what)).child(label(rooms::react_emoji(what), size * 0.58, 400.0, Color::WHITE)));
    }
    let out = col().w_full().px(pad).gap(6.0).child(faces);
    if tv {
        let mut quick = row().w_full().gap(5.0).flex_wrap();
        for (i, words) in rooms::QUICK_LINES.iter().enumerate() {
            quick = quick.child(el().key(format!("room-quick-{i}")).h(28.0).px(9.0).radius(14.0).center().fill(white(0.10)).cursor(Cursor::Pointer).focusable(true).press_on_return().tv()
                .focus_fill(white(0.20)).label(*words).on_press(move |s: &mut State| rooms::send_chat(s, words)).child(label(*words, 11.5, 500.0, Color::WHITE)));
        }
        return out.child(quick);
    }
    let h = if phone_layout() { TOUCH } else { 40.0 };
    let ready = !s.room_chat_edit.text.trim().is_empty();
    let field = text_input(&s.room_chat_edit, TextStyle::new(14.0, 400.0)).key("room-chat-input")
        .label("Message the room").placeholder("Message", white(0.4)).color(Color::WHITE).single_line().max_len(500).grow(1.0).shrink().min_w(0.0)
        .on_edit(|s: &mut State| &mut s.room_chat_edit).on_submit(|s: &mut State, _tx| rooms::send_chat_field(s));
    out.child(row().w_full().h(h).pl(14.0).pr(4.0).gap(6.0).radius(h / 2.0).items_center().fill(white(0.09)).child(field)
        .child(el().key("room-chat-send").size(h - 8.0, h - 8.0).radius(h / 2.0 - 4.0).center().fill(white(if ready { 1.0 } else { 0.10 })).cursor(Cursor::Pointer)
            .focusable(true).press_on_return().label("Send").help("Send").on_press(|s: &mut State, _: &mut Tx| rooms::send_chat_field(s))
            .child(icon(SEND_GLYPH, 16.0).color(if ready { Color::BLACK } else { white(0.5) }))))
}

#[cfg(test)]
thread_local! {
    static ROOM_BUTTONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ROOM_LAYERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times the player's room button was built since the last call.
#[cfg(test)]
pub(crate) fn take_room_buttons() -> usize { ROOM_BUTTONS.with(|c| c.replace(0)) }

/// How many times the player's sidebar or bubble was built since the last call.
#[cfg(test)]
pub(crate) fn take_room_layers() -> usize { ROOM_LAYERS.with(|c| c.replace(0)) }

/// Notes that the player's room button was built, for the hidden-controls test.
pub(crate) fn note_room_button() {
    #[cfg(test)]
    ROOM_BUTTONS.with(|c| c.set(c.get() + 1));
}

/// With the sidebar away: the one bubble over the picture, for as long as what it says is news. Pressed, the sidebar is back.
pub(crate) fn bubble(s: &State, safe: [f32; 4]) -> Option<El> {
    if rooms::beside(s) { return None; }
    let out = rooms::with_chrome(s, |chrome| {
        let (name, words, big) = chrome.news?;
        let phone = phone_layout();
        let bubble = player_panel(row().key("room-bubble")).max_w(340.0).h(if big { 44.0 } else { 38.0 }).px(15.0).gap(8.0).radius(22.0).items_center().cursor(Cursor::Pointer)
            .label(format!("{name} {words}")).on_press(|s: &mut State, tx: &mut Tx| open_room(s, tx, "player-room"))
            .children((!name.is_empty()).then(|| label(name.to_string(), small_text(), 600.0, colour_of(name)).truncate().shrink()))
            .child(label(words.to_string(), if big { 22.0 } else { small_text() }, 500.0, Color::WHITE).truncate().shrink());
        Some(bubble.pin(None, None, Some(safe[1] + if phone { 16.0 } else { 28.0 }), Some(safe[2] + if phone { 104.0 } else { 136.0 })))
    });
    #[cfg(test)]
    if out.is_some() { ROOM_LAYERS.with(|c| c.set(c.get() + 1)); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use crate::rooms::{Line, Member, Media, Playback, Reaction, Sharing, Snapshot, View};
    use rune::{App, AppSpec, Key};

    type Rt = rune::Runtime<State>;

    #[cfg(engine)]
    struct AlwaysPlaying { surface: rune::NativeSurface }
    #[cfg(engine)]
    impl crate::backend::Backend for AlwaysPlaying {
        fn duration(&self) -> f64 { 7200.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn surface(&self) -> &rune::NativeSurface { &self.surface }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { true }
        fn time(&self) -> f64 { 10.0 }
        fn set_playing(&self, _: bool) {}
        fn seek(&self, _: f64) {}
        fn set_speed(&self, _: f64) {}
        fn set_volume(&self, _: f32) {}
        fn tracks(&self) -> std::sync::Arc<[crate::backend::Track]> { Vec::new().into() }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _: i32) {}
        fn subtitles(&self, _: f64) -> crate::subs::Subtitles { Default::default() }
        fn set_subtitles(&self, _: crate::subs::How) {}
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<crate::backend::Reading> { None }
        fn facts(&self, _: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    fn harness(s: &State, cx: &mut Cx<State>) -> El {
        let (w, h) = cx.window_size();
        let base = el().key("harness").w_full().h_full().fill(Color::BLACK);
        // The popover's part stands alone here, as it does inside the devices sheet.
        if !rooms::in_room(s) { return base.child(popover_part(s)); }
        if let Some(layer) = room_layer(s, w, h) { return base.child(layer); }
        base.children(side(s, w, h, [0.0; 4])).children(bubble(s, [0.0; 4]))
    }

    fn size() -> (f32, f32) { if on_tv() { (960.0, 540.0) } else if forced_phone() || phone_layout() { (412.0, 900.0) } else { (1440.0, 900.0) } }

    fn runtime(fill: impl FnOnce(&mut State)) -> Rt {
        rooms::reset();
        let sz = size();
        let app = App::new(AppSpec::without_init("t", sz, harness));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, harness, sz, rune::Env::new(true, 1.0));
        rt.hooks.on_key_capture = Some(rooms::key);
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn settle(rt: &mut Rt) { for _ in 0..20 { rt.frame(1.0 / 60.0); } }

    fn press_key(rt: &mut Rt, key: &str) {
        rt.update(|_, tx| tx.focus_when_shown(key, true));
        settle(rt);
        assert_eq!(rt.core().focused_key().as_deref(), Some(key), "focus reached {key}");
        rt.key(rune::KeyEvent { key: Key::Enter, mods: Default::default() });
        rt.key_up(rune::KeyEvent { key: Key::Enter, mods: Default::default() });
        settle(rt);
    }

    fn press_back(rt: &mut Rt) {
        rt.key(rune::KeyEvent { key: Key::Escape, mods: Default::default() });
        rt.key_up(rune::KeyEvent { key: Key::Escape, mods: Default::default() });
        settle(rt);
    }

    fn says(rt: &Rt, words: &str) -> bool { rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(words))) }

    fn has(rt: &Rt, key: &str) -> bool { rt.elements().iter().any(|e| e.path.split('/').any(|k| k == key) || e.key.as_deref() == Some(key)) }

    fn member(id: &str, name: &str, host: bool, here: bool, has: &str) -> Member {
        Member { id: id.into(), name: name.into(), host, here, has: has.into(), device: "phone".into() }
    }

    fn view(host_only: bool, sharing: bool, live: bool) -> View {
        let media = Media {
            kind: if live { "live".into() } else { "movie".into() }, ids: vec![("tmdb".into(), "1".into())], title: "Dune: Part Two".into(),
            year: Some(2024), season: None, episode: None, runtime_ms: if live { 0 } else { 2_660_000 }, channel: live.then(|| "game|1".into()),
        };
        View {
            id: "r1".into(), title: "Dune: Part Two".into(), code: "ABCD2345".into(),
            members: vec![member("h", "Sam", true, true, "own"), member("g", "Ada", false, true, "other_version"), member("b", "Bea", false, false, "none")],
            playback: Playback { media: Some(media), playing: false, at_ms: 724_000, host_ms: 0, seq: 4, by: "g".into(), what: "paused".into() },
            host_only, sharing: Sharing { on: sharing, up_bps: rooms::SHARE_UP_BPS, fits: true, ticket: None, item: None, generation: 0 }, seq: 8,
        }
    }

    fn room_snapshot(role: &str, state: &str, host_only: bool, sharing: bool, live: bool) -> Snapshot {
        Snapshot {
            open: matches!(state, "joined" | "waiting" | "connecting" | "reconnecting"),
            ended: state == "ended", role: role.into(), you: if role == "host" { "h" } else { "g" }.into(),
            code: "ABCD2345".into(), state: state.into(), view: (state == "joined").then(|| view(host_only, sharing, live)),
            knocks: vec![crate::rooms::Knock { ask: "ask-1".into(), from: crate::rooms::Person { user: "u".into(), name: "Cy".into() }, device: "tv".into() }],
            chat: vec![Line { from: "g".into(), name: "Ada".into(), text: "Ready?".into(), at: 1 }],
            reaction: None,
            sync: (role == "guest" && state == "joined").then(|| crate::rooms::Sync { playing: false, at_ms: 724_000 }),
            refusal: (state == "refused").then(|| "The host didn't let you in.".into()),
            error: (state == "failed").then(|| "Couldn't reach the host.".into()), rev: 7, media: None, share: None,
        }
    }

    fn shown(s: &mut State, snap: Snapshot) {
        rooms::reset();
        rooms::open(s);
        let _ = rooms::adopt(s, snap);
    }

    /// The same, with the code, the switches and the way out unfolded.
    fn unfolded(s: &mut State, snap: Snapshot) { shown(s, snap); rooms::fold_settings(); }

    /// Every state of the room draws its words on every layout: no room, join, waiting, connecting, reconnecting,
    /// in room as host and guest, host-only lock, sharing confirmation, shared live, ended, refused and failed.
    #[test]
    fn every_room_state_is_drawn_on_every_layout() {
        let mut rt = runtime(|s| shown(s, room_snapshot("guest", "waiting", false, false, false)));
        assert!(!has(&rt, "room-panel") && has(&rt, "devices-together") && says(&rt, "Waiting for the host to let you in."), "no sidebar before the room is on");
        rt.update(|s, _| shown(s, room_snapshot("guest", "connecting", false, false, false)));
        settle(&mut rt);
        assert!(says(&rt, "Joining the room"));
        rt.update(|s, _| shown(s, room_snapshot("guest", "reconnecting", false, false, false)));
        settle(&mut rt);
        assert!(has(&rt, "room-state"));
        rt.update(|s, _| shown(s, room_snapshot("host", "joined", false, false, false)));
        settle(&mut rt);
        assert!(!has(&rt, "room-leave") && !has(&rt, "room-share"), "the host's controls are folded away until asked for");
        rt.update(|_, _| rooms::fold_settings());
        settle(&mut rt);
        for k in ["room-panel", "room-code", "room-copy", "room-actor", "room-members", "room-member-h", "room-member-g", "room-member-b",
            "room-host-only", "room-share", "room-chat-list", "room-react-heart", "room-leave"] {
            assert!(has(&rt, k), "host room has {k}");
        }
        assert!(says(&rt, "Ada paused at 12:04") && says(&rt, "Reconnecting"));
        rt.update(|s, _| shown(s, room_snapshot("guest", "joined", true, true, false)));
        settle(&mut rt);
        assert!(says(&rt, "Only Sam can control") && !has(&rt, "room-host-only"), "guest cannot toggle host controls");
        assert!(!says(&rt, "can't play it"), "the guest is no longer told the host's stream cannot play");
        rt.update(|s, _| shown(s, room_snapshot("host", "joined", false, false, true)));
        settle(&mut rt);
        assert!(says(&rt, "Shared live · Dune: Part Two"));
        rt.update(|s, _| shown(s, room_snapshot("guest", "ended", false, false, false)));
        settle(&mut rt);
        assert!(says(&rt, "Host ended the room.") && has(&rt, "room-leave"));
        rt.update(|s, _| shown(s, room_snapshot("guest", "refused", false, false, false)));
        settle(&mut rt);
        assert!(says(&rt, "didn't let you in"));
        rt.update(|s, _| shown(s, room_snapshot("guest", "failed", false, false, false)));
        settle(&mut rt);
        assert!(says(&rt, "Couldn't reach the host."));
        rt.update(|s, _| { rooms::reset(); rooms::open(s); });
        settle(&mut rt);
        assert!(has(&rt, "room-start") && has(&rt, "room-join-open"));
        rt.update(|s, tx| rooms::show_join(s, tx));
        settle(&mut rt);
        assert!(has(&rt, "room-code-input") && has(&rt, "room-join"));
    }

    /// A guest is offered the host's stream only where the app can open its local stream address; both the shown and
    /// hidden branches are checked in one build.
    #[test]
    fn the_hosts_stream_button_is_offered_only_where_it_can_play() {
        let offered = |playable: bool| {
            let _playable = rooms::HostStreamPlayable::set(playable);
            let mut snap = room_snapshot("guest", "joined", false, true, false);
            snap.media = Some(crate::rooms::RoomMedia { url: "http://127.0.0.1:9/api/room/media".into(), item: "Movie|tmdb=1|||".into(), generation: 0, live: false, ranges: true });
            let mut rt = runtime(|s| {
                unfolded(s, snap);
                #[cfg(engine)]
                crate::test_backend(Box::new(AlwaysPlaying { surface: rune::NativeSurface::new() }));
                s.play(crate::Playing { media_key: "movie|1|1".into(), title: "Dune: Part Two".into(), tmdb: Some(1), ..Default::default() }, vec![]);
                if let Some(p) = &mut s.play { p.duration = 2660.0; }
            });
            settle(&mut rt);
            has(&rt, "room-watch-host")
        };
        assert!(!offered(false), "the host's stream button is hidden where no player can open its address");
        assert!(offered(true), "the host's stream button is offered where a player can open its address");
    }

    /// A version that differs and a missing copy both draw the nudge, and sending the host's stream is a real
    /// switch that asks core for the transport.
    #[test]
    fn a_version_nudge_and_the_sharing_row_are_shown() {
        let mut rt = runtime(|s| {
            unfolded(s, room_snapshot("host", "joined", false, false, false));
        });
        assert!(has(&rt, "room-share") && rt.elements().iter().any(|e| e.label.as_deref() == Some("Off")));
        assert!(!has(&rt, "room-share-confirm") && !has(&rt, "room-share-yes"));
        rooms::clear_sent();
        rt.update(|s, _| rooms::set_sharing(s, true));
        settle(&mut rt);
        let log = rooms::sent_log();
        assert_eq!(log.first().map(|x| x.0.as_str()), Some("/api/room/share"));
        assert!(log.first().is_some_and(|x| x.1.contains("\"on\":true")), "turning sending on asks core: {log:?}");
        let snap = room_snapshot("guest", "joined", false, false, false);
        rt.update(|s, _| { rooms::reset(); rooms::open(s); rooms::adopt(s, snap); });
        settle(&mut rt);
        // A guest with no player open is still looking; a player on another title is not a missing source when the room
        // already says this device has the copy.
        assert!(!says(&rt, "Not in your sources. Stay in the room?"));
        rt.update(|s, _| { s.play(crate::Playing { title: "Other Film".into(), media_key: "movie|none|2".into(), ..Default::default() }, vec![]); });
        settle(&mut rt);
        assert!(!says(&rt, "Not in your sources. Stay in the room?"), "the room says this device has another version");
        let mut none = room_snapshot("guest", "joined", false, false, false);
        if let Some(v) = none.view.as_mut() { if let Some(m) = v.members.iter_mut().find(|m| m.id == "g") { m.has = "none".into(); } }
        rt.update(|s, _| { rooms::reset(); rooms::open(s); rooms::adopt(s, none); });
        settle(&mut rt);
        assert!(says(&rt, "Not in your sources. Stay in the room?"), "only the room's report of no copy says it is missing");
        assert_eq!(rooms::version_nudge(7_200_000, 7_680_000).unwrap().contains("8 min"), true);
    }

    /// A guest whose library has the room's title and who plays another film keeps that copy in the snapshot their
    /// host reports, so neither the room sheet nor the player nudge calls it missing.
    #[test]
    fn a_guest_with_the_copy_playing_another_film_is_not_told_it_is_missing() {
        let mut snap = room_snapshot("guest", "joined", false, false, false);
        if let Some(v) = snap.view.as_mut() {
            if let Some(m) = v.members.iter_mut().find(|m| m.id == "g") { m.has = "own".into(); }
        }
        let mut rt = runtime(|s| {
            shown(s, snap);
            s.play(crate::Playing { title: "Other Film".into(), media_key: "movie|none|2".into(), tmdb: Some(2), ..Default::default() }, vec![]);
        });
        // Apply the guest's latest has report as the host's snapshot would.
        fn feed_has(rt: &mut Rt) {
            let has = rooms::sent_log().into_iter().rev().find(|(p, _)| p == "/api/room/play")
                .and_then(|(_, b)| serde_json::from_str::<serde_json::Value>(&b).ok())
                .and_then(|v| v["has"].as_str().map(str::to_string));
            let Some(has) = has else { return; };
            rt.update(|s, _| {
                let mut snap = rooms::snapshot(s);
                if let Some(v) = snap.view.as_mut() {
                    if let Some(m) = v.members.iter_mut().find(|m| m.id == "g") { m.has = has.clone(); }
                }
                rooms::adopt(s, snap);
            });
            settle(rt);
        }
        rooms::clear_sent();
        rt.update(|s, tx| { let _ = rooms::poll(s, s.clock, tx); });
        feed_has(&mut rt);
        // The guest's sources have the room's film: answer core's lookup with a copy.
        rt.update(|s, _| { rooms::answer_room_get(s, "/api/sources/", Ok(json!({ "sources": [{ "key": "movie|ada|1", "origin": "playlist", "recommended": true }] }))); });
        settle(&mut rt);
        assert_eq!(rt.state.play.as_ref().map(|p| p.item.media_key.as_str()), Some("movie|ada|1"), "the guest opened their own copy");
        rooms::clear_sent();
        rt.update(|s, tx| { let _ = rooms::poll(s, s.clock, tx); });
        feed_has(&mut rt);
        // Back to another film: the room still has the copy they reported, and a failed source check changes nothing.
        rt.update(|s, _| { s.play(crate::Playing { title: "Other Film".into(), media_key: "movie|none|2".into(), tmdb: Some(2), ..Default::default() }, vec![]); });
        rooms::clear_sent();
        rt.update(|s, tx| { let _ = rooms::poll(s, s.clock, tx); });
        feed_has(&mut rt);
        rt.update(|s, _| { rooms::answer_room_get(s, "/api/sources/", Err("http status: 503".into())); });
        settle(&mut rt);
        rooms::clear_sent();
        rt.update(|s, tx| { let _ = rooms::poll(s, s.clock, tx); });
        feed_has(&mut rt);
        assert!(!rooms::sent_log().iter().any(|(p, b)| p == "/api/room/play" && b.contains("\"none\"")), "another player is not a missing source: {:?}", rooms::sent_log());
        assert!(!says(&rt, "Not in your sources. Stay in the room?"), "no missing notice while their sources hold the copy");
    }

    /// A guest whose own sources have no copy is told so in the room panel even with no player open, and stays in the room.
    #[test]
    fn a_guest_with_no_own_copy_is_told_and_may_stay() {
        let mut snap = room_snapshot("guest", "joined", false, false, false);
        if let Some(v) = snap.view.as_mut() {
            if let Some(m) = v.members.iter_mut().find(|m| m.id == "g") { m.has = "none".into(); }
        }
        let mut rt = runtime(|s| shown(s, snap));
        rooms::clear_sent();
        rt.update(|s, tx| { let _ = rooms::poll(s, s.clock, tx); });
        rt.update(|s, _| { rooms::answer_room_get(s, "/api/sources/", Ok(json!({ "sources": [] }))); });
        settle(&mut rt);
        assert!(rt.state.play.is_none(), "nothing was opened");
        assert!(says(&rt, "Not in your sources. Stay in the room?") && says(&rt, "No copy"), "the guest is told, and so are the others");
        assert_eq!(rooms::stage(&rt.state), Stage::InRoom, "and may stay in the room");
    }

    /// Every control in a room can be focused like a remote moves focus and pressed with OK; the host-only control is
    /// only offered to the host, sharing is shown unavailable and asks nothing, and a phone types while a TV picks
    /// short messages.
    #[test]
    fn every_control_is_reached_and_pressed_like_a_remote() {
        let mut rt = runtime(|s| unfolded(s, room_snapshot("host", "joined", false, false, false)));
        // A remote focuses each control and OK presses it.
        rooms::clear_sent();
        press_key(&mut rt, "room-host-only");
        assert_eq!(rooms::sent_log().first().map(|x| x.0.as_str()), Some("/api/room/host-only"));
        assert!(has(&rt, "room-share") && !has(&rt, "room-share-confirm"), "sharing is a switch, not a confirmation");
        rooms::clear_sent();
        press_key(&mut rt, "room-share");
        assert_eq!(rooms::sent_log().first().map(|x| x.0.as_str()), Some("/api/room/share"));
        rooms::clear_sent();
        press_key(&mut rt, "room-react-heart");
        assert_eq!(rooms::sent_log().first().map(|x| x.0.as_str()), Some("/api/room/react"));
        rooms::clear_sent();
        press_key(&mut rt, "room-copy");
        assert!(rt.take_copy_request().is_some_and(|c| c.content().text().contains("ABCD2345")));
        rooms::clear_sent();
        press_key(&mut rt, "room-share-code");
        assert!(rt.take_copy_request().is_some_and(|c| c.content().text().contains("Join me on zedTV")));
        rooms::clear_sent();
        press_key(&mut rt, "room-allow-ask-1");
        assert_eq!(rooms::sent_log().first().map(|x| x.0.as_str()), Some("/api/room/answer"));
        rooms::clear_sent();
        press_key(&mut rt, "room-deny-ask-1");
        assert_eq!(rooms::sent_log().first().map(|x| x.0.as_str()), Some("/api/room/answer"));
        // A phone or computer types; the TV offers short messages and reactions to the remote.
        let keys: &[&str] = if on_tv() { &["room-react-heart", "room-quick-0", "room-quick-1", "room-quick-2", "room-quick-3"] }
            else { &["room-react-heart", "room-react-laugh", "room-chat-input", "room-chat-send"] };
        for k in keys {
            rt.update(|_, tx| tx.focus_when_shown(*k, true));
            settle(&mut rt);
            assert_eq!(rt.core().focused_key().as_deref(), Some(*k), "{k} is a focus stop");
        }
        if on_tv() {
            assert!(!has(&rt, "room-chat-input"), "the TV lets a phone type");
            rooms::clear_sent();
            press_key(&mut rt, "room-quick-0");
            assert_eq!(rooms::sent_log().first().map(|x| x.0.as_str()), Some("/api/room/chat"));
        } else {
            rt.update(|s, _| s.room_chat_edit = rune::TextEdit::new("Hello all"));
            settle(&mut rt);
            rooms::clear_sent();
            press_key(&mut rt, "room-chat-send");
            let log = rooms::sent_log();
            assert_eq!(log.first().map(|x| x.0.as_str()), Some("/api/room/chat"));
            assert!(log.first().is_some_and(|x| x.1.contains("Hello all")));
        }
        rooms::clear_sent();
        press_key(&mut rt, "room-leave");
        assert_eq!(rooms::sent_log().first().map(|x| x.0.as_str()), Some("/api/room/leave"));
        // The close control leaves the sheet without touching the room.
        rt.update(|s, _| shown(s, room_snapshot("host", "joined", false, false, false)));
        settle(&mut rt);
        rooms::clear_sent();
        press_key(&mut rt, "room-close");
        assert!(!has(&rt, "room-panel") && rooms::sent_log().is_empty());
    }

    /// Back closes the sheet only; the room stays open and leaves or ends by its own button, and no room does nothing.
    #[test]
    fn back_closes_the_sheet_and_leaves_the_room_to_its_own_button() {
        let mut rt = runtime(|s| shown(s, room_snapshot("guest", "joined", false, false, false)));
        assert!(has(&rt, "room-panel"));
        press_back(&mut rt);
        assert!(!has(&rt, "room-panel") && !rooms::is_open(&rt.state), "the first Back closes the sheet");
        assert!(rooms::sent_log().is_empty(), "closing the sheet does not leave core's room");
        assert_eq!(rooms::stage(&rt.state), Stage::InRoom);
        rooms::clear_sent();
        press_back(&mut rt);
        assert!(rooms::sent_log().is_empty(), "Back on the player or page does not leave or end the room");
        assert_eq!(rooms::stage(&rt.state), Stage::InRoom, "the room stays open");
        // With no room the key is left to the page.
        rooms::clear_sent();
        let mut quiet = runtime(|_| {});
        press_back(&mut quiet);
        assert!(rooms::sent_log().is_empty());
    }

    /// Nothing is asked of core while no room is open: the closed sheet, the open start/join sheet, and a made-up
    /// sample all keep the wire quiet until start or join is pressed.
    #[test]
    fn no_room_means_no_request_to_core() {
        rooms::clear_sent();
        let mut rt = runtime(|_| {});
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert!(rooms::sent_log().is_empty(), "closed sheet");
        rt.update(|s, tx| { rooms::open(s); tx.instant(); });
        settle(&mut rt);
        assert!(has(&rt, "room-start") && !has(&rt, "room-panel"));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert!(rooms::sent_log().is_empty(), "open start sheet");
        press_key(&mut rt, "room-join-open");
        settle(&mut rt);
        assert!(rooms::sent_log().is_empty(), "open join form");
        rt.update(|s, _| s.room_code_edit = rune::TextEdit::new("ABCD2345"));
        settle(&mut rt);
        press_key(&mut rt, "room-join");
        let log = rooms::sent_log();
        assert_eq!(log.first().map(|x| x.0.as_str()), Some("/api/room/join"));
        // A made-up sample never sends even when a control is pressed.
        rooms::clear_sent();
        rt.update(|s, _| { rooms::sample(s, "room"); });
        settle(&mut rt);
        press_key(&mut rt, "room-react-heart");
        assert!(rooms::sent_log().is_empty(), "the sample is local only");
    }

    /// A TV's remote types a room code through the TV keyboard; a computer or phone types into the field directly.
    #[test]
    fn a_tv_types_a_room_code_into_the_room_field() {
        let mut rt = runtime(|_| {});
        rt.update(|s, tx| { rooms::reset(); rooms::open(s); rooms::show_join(s, tx); });
        settle(&mut rt);
        assert!(has(&rt, "room-code-input"), "the join form has a room code field");
        let input = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("room-code-input")).expect("the room code field");
        assert_eq!(input.label.as_deref(), Some("Room code"), "the room code field is named for a screen reader");
        if !on_tv() { return; }
        // OK on the field opens the TV keyboard bound to the room code; its keys edit the code Join sends.
        press_key(&mut rt, "room-code-input");
        assert_eq!(rt.state.tv_field_key, "room-code-input");
        rt.update(|s, _| for ch in "abcd234".chars() { s.tv_keyboard_char(ch); });
        assert_eq!(rt.state.room_code_edit.text, "abcd234");
        rooms::clear_sent();
        rt.update(|s, tx| rooms::join_room(s, tx));
        let log = rooms::sent_log();
        assert_eq!(log.first().map(|x| x.0.as_str()), Some("/api/room/join"));
        assert!(log.first().is_some_and(|x| x.1.contains("ABCD234")));
    }

    /// The room has a part of the player's window of its own, which the picture gives up; put away, the picture is whole and
    /// one bubble says the last thing that happened.
    #[test]
    fn the_player_keeps_chat_and_reactions_beside_the_picture_or_in_one_bubble() {
        let sz = layout_size();
        let mut rt = full_runtime_at(sz, |s| {
            let mut snap = room_snapshot("guest", "joined", false, false, false);
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
            rooms::adopt(s, snap.clone());
            snap.reaction = Some(Reaction { from: "h".into(), name: "Sam".into(), what: "heart".into(), at: 1 });
            rooms::adopt(s, snap);
        }, false);
        let rect = |rt: &Rt, key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect).unwrap_or_else(|| panic!("{key} is there"));
        for k in ["room-panel", "room-react-heart", "room-chat-list"] { assert!(has(&rt, k), "{k} is beside the picture"); }
        assert!(!has(&rt, "room-bubble"), "the sidebar or a bubble, never both");
        assert!(says(&rt, "Ready?") && says(&rt, "❤️"), "the reaction is among the messages");
        let (panel, player) = (rect(&rt, "room-panel"), rect(&rt, "player"));
        assert!(!overlaps(panel, player), "nothing of the room lies over the picture: {panel:?} {player:?}");
        assert!(inside(panel, sz.0, sz.1) && player[2] * player[3] > sz.0 * sz.1 * 0.3, "the picture keeps its share: {player:?}");
        if desktop_layout() { assert!(rect(&rt, "room-close")[1] >= 38.0, "clear of the window's own buttons"); }
        rt.update(|s, _| rooms::show_side(s, false));
        settle(&mut rt);
        assert!(!has(&rt, "room-panel") && rect(&rt, "player")[2] > sz.0 - 1.0, "the picture has the window again");
        assert!(has(&rt, "room-bubble") && says(&rt, "❤️"));
        // What came last is what it says.
        rt.update(|s, _| {
            let mut next = rooms::snapshot(s);
            s.clock += 1.0;
            if let Some(v) = next.view.as_mut() { v.playback.seq += 1; v.playback.what = "paused".into(); v.playback.by = "h".into(); v.playback.at_ms = 724_000; }
            rooms::adopt(s, next);
        });
        settle(&mut rt);
        assert!(has(&rt, "room-bubble") && says(&rt, "Sam paused") && !says(&rt, "❤️"), "one bubble, with the newest");
        rt.update(|s, tx| open_room(s, tx, "player-room"));
        settle(&mut rt);
        assert!(has(&rt, "room-panel") && says(&rt, "Sam paused") | says(&rt, "Sam") && !has(&rt, "room-bubble"), "it leads back to the room");
    }

    /// What is typed to the room is never a shortcut of the player's.
    #[test]
    fn writing_to_the_room_presses_no_shortcut() {
        if on_tv() { return; }
        let mut rt = full_runtime_at(layout_size(), |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
            rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
        }, false);
        rt.update(|_, tx| tx.focus_when_shown("room-chat-input", true));
        settle(&mut rt);
        assert_eq!(rt.core().focused_key().as_deref(), Some("room-chat-input"));
        let muted = rt.state.play.as_ref().map(|p| p.muted);
        for key in ["m", "f", "n", " "].map(|k| Key::Text(k.into())) {
            rt.key(rune::KeyEvent { key: key.clone(), mods: Default::default() });
            rt.key_up(rune::KeyEvent { key, mods: Default::default() });
            settle(&mut rt);
        }
        assert!(rt.state.play.is_some() && rt.state.play.as_ref().map(|p| p.muted) == muted && !rt.state.fullscreen && !rt.state.small, "the player did nothing");
        press_back(&mut rt);
        assert!(rt.state.play.is_some(), "Escape leaves the message, not the film");
    }

    /// A room begun in the popover closes it and takes its place beside the film.
    #[cfg(linked)]
    #[test]
    fn a_room_begun_in_the_popover_takes_its_place_beside_the_film() {
        let mut rt = full_runtime_at(layout_size(), |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
            crate::devices::show(s, None);
        }, false);
        assert!(has(&rt, "devices-together") && has(&rt, "room-start") && !has(&rt, "room-panel"));
        rooms::clear_sent();
        press_key(&mut rt, "room-start");
        assert_eq!(rooms::sent_log().first().map(|x| x.0.as_str()), Some("/api/room/open"));
        let mut snap = room_snapshot("host", "joined", false, false, false);
        snap.chat.clear(); snap.knocks.clear();
        if let Some(v) = snap.view.as_mut() { v.members.truncate(1); }
        rt.update(|s, _| rooms::apply_reply(s, Ok(json!({ "open": true, "role": "host", "you": "h", "code": "ABCD2345", "state": "joined", "rev": 7,
            "view": { "id": "r1", "title": "Dune", "code": "ABCD2345", "members": [{ "id": "h", "name": "Sam", "host": true, "here": true, "has": "own", "device": "pc" }], "playback": { "seq": 1 }, "seq": 1 } }))));
        settle(&mut rt);
        assert!(!rt.state.devices.open && has(&rt, "room-panel"), "the popover made way for the room");
        assert!(has(&rt, "room-alone") && says(&rt, "ABCD2345"), "alone, it shows how to bring the others");
    }

    fn full_runtime_at(sz: (f32, f32), fill: impl FnOnce(&mut State), poll: bool) -> Rt {
        rooms::reset();
        // The player's Devices button and Watch together fallback are part of the real layout.
        #[cfg(linked)]
        crate::devices::pretend();
        let app = App::new(AppSpec::without_init("t", sz, crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        s.library = Some(Default::default());
        fill(&mut s);
        let mut rt = rune::Runtime::new(s, crate::ui::view, sz, rune::Env::new(true, 1.0));
        rt.hooks.on_key_capture = Some(crate::on_key);
        if poll { rt.poll = Some(crate::poll); }
        for _ in 0..10 { rt.frame(1.0 / 60.0); }
        rt
    }

    fn full_runtime(fill: impl FnOnce(&mut State), poll: bool) -> Rt { full_runtime_at(size(), fill, poll) }

    /// The three layout test sizes: computer, phone, TV.
    fn layout_size() -> (f32, f32) { if on_tv() { (960.0, 540.0) } else if forced_phone() || phone_layout() { (412.0, 892.0) } else { (1440.0, 900.0) } }

    fn inside(r: [f32; 4], w: f32, h: f32) -> bool { r[0] >= -0.5 && r[1] >= -0.5 && r[0] + r[2] <= w + 0.5 && r[1] + r[3] <= h + 0.5 }

    fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] - 0.5 && a[0] + a[2] > b[0] + 0.5 && a[1] < b[1] + b[3] - 0.5 && a[1] + a[3] > b[1] + 0.5
    }

    /// The player's Watch together button, opening More on a layout whose row is full, with its element.
    fn room_button(rt: &mut Rt) -> (String, rune::ElementInfo) {
        if !has(rt, "player-room") {
            assert!(has(rt, "player-more"), "a full row carries More for Watch together");
            press_key(rt, "player-more");
            assert!(has(rt, "more-room"), "More carries Watch together");
        }
        let key = if has(rt, "player-room") { "player-room" } else { "more-room" };
        let e = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).expect("the Watch together button");
        (key.to_string(), e)
    }

    fn title_with_copy(title: &str, tmdb: i64) -> crate::Open {
        let card = crate::Card { key: format!("movie:{tmdb}"), title: title.into(), tmdb: Some(tmdb), ..Default::default() };
        let copy = crate::model::Copy { label: "1080p".into(), url: "http://p.example/film.mkv".into(), media_key: format!("movie|p|{tmdb}"), quality: 1080, ..Default::default() };
        crate::Open {
            card: card.clone(),
            page: Some(crate::TitlePage { card, copies: vec![copy], ..Default::default() }),
            season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None,
        }
    }

    /// The title page's Watch together pill opens the sheet, without asking core anything until a button is pressed.
    #[test]
    fn the_title_pills_watch_together_opens_the_sheet_on_every_layout() {
        rooms::clear_sent();
        let mut rt = full_runtime(|s| { s.open.push(title_with_copy("Dune", 1)); }, false);
        assert!(has(&rt, "watch-together"), "the title page carries the Watch together pill");
        press_key(&mut rt, "watch-together");
        assert!(rt.state.devices.open && has(&rt, "devices-together") && !has(&rt, "room-panel"), "the pill opened the devices popover");
        assert!(says(&rt, "Start a room") && says(&rt, "Join with a code"));
        assert!(rooms::sent_log().is_empty(), "opening the sheet asks core nothing");
    }

    /// A room link the app is handed opens the join form with its code already in it, asking core nothing yet.
    #[test]
    fn a_room_link_opens_the_join_form_from_the_app() {
        rooms::clear_sent();
        let mut rt = full_runtime(|_| {}, false);
        rt.update(|s, tx| s.accept_open_url("https://zedtv.jask-aran.com/r/AB-CD23?from=share", tx));
        settle(&mut rt);
        assert!(rt.state.devices.open && rooms::join_form(&rt.state), "the link opened the join form");
        assert_eq!(rt.state.room_code_edit.text, "ABCD23");
        assert!(has(&rt, "devices-together") && has(&rt, "room-code-input"));
        assert!(rooms::sent_log().is_empty(), "the link alone asks core nothing");
    }

    /// The room's button among the player's controls brings its part of the window back once it was put away.
    #[test]
    fn the_players_room_button_brings_the_sidebar_back() {
        let mut rt = full_runtime(|s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            let _ = rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
        }, false);
        assert!(has(&rt, "player") && has(&rt, "room-panel"));
        press_key(&mut rt, "room-close");
        assert!(!has(&rt, "room-panel") && has(&rt, "player") && rooms::in_room(&rt.state), "put away, and still in the room");
        let (key, _) = room_button(&mut rt);
        press_key(&mut rt, &key);
        assert!(has(&rt, "room-panel") && has(&rt, "player"), "the button brings it back");
    }

    /// Back through the app's key path closes the room sheet first, not the page or the player underneath it.
    #[test]
    fn back_closes_the_room_panel_first_through_the_app_key_path() {
        rooms::clear_sent();
        let mut rt = full_runtime(|s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            rooms::open(s);
            let _ = rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
        }, false);
        assert!(has(&rt, "room-panel") && has(&rt, "player"));
        press_back(&mut rt);
        assert!(!rooms::is_open(&rt.state), "the first Back leaves the room's controls");
        assert!(has(&rt, "player") && has(&rt, "room-panel"), "the film stays up, with the room beside it");
        assert!(rooms::sent_log().is_empty(), "closing the panel leaves the room alone");
    }

    /// With the app's real poll running and no room open, no room request is made; opening the sheet still asks nothing.
    #[test]
    fn nothing_is_asked_of_core_while_no_room_is_open_in_the_app_poll() {
        rooms::clear_sent();
        let mut rt = full_runtime(|s| { s.open.push(title_with_copy("Dune", 1)); }, true);
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(rooms::sent_log().is_empty(), "no room means no room request: {:?}", rooms::sent_log());
        press_key(&mut rt, "watch-together");
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert!(has(&rt, "devices-together"));
        assert!(rooms::sent_log().is_empty(), "an open sheet without start or join asks nothing: {:?}", rooms::sent_log());
    }

    /// Watching a film in a room copies no room snapshot per frame: the player's room layer reads it in place.
    #[test]
    fn drawing_the_player_in_a_room_copies_no_snapshot_per_frame() {
        let mut rt = full_runtime(|s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            let mut snap = room_snapshot("guest", "joined", false, false, false);
            snap.chat = (0..100).map(|i| Line { from: "g".into(), name: "Ada".into(), text: format!("line {i}"), at: i }).collect();
            rooms::adopt(s, snap);
        }, false);
        assert!(has(&rt, "player") && has(&rt, "room-panel"), "the player is drawn with the room's chat");
        assert!(says(&rt, "line 99"), "the latest chat line is drawn");
        rooms::clear_snapshot_clones();
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        assert_eq!(rooms::snapshot_clones(), 0, "the player copied the room snapshot on each frame");
    }

    /// An active reaction and the room's chrome are read in place while drawing the player, not copied each frame.
    #[test]
    fn drawing_the_player_in_a_room_copies_no_chrome_per_frame() {
        let mut rt = full_runtime(|s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            let mut snap = room_snapshot("guest", "joined", false, false, false);
            snap.reaction = Some(Reaction { from: "h".into(), name: "Sam".into(), what: "heart".into(), at: 1 });
            rooms::adopt(s, snap);
            rooms::show_side(s, false);
        }, false);
        assert!(has(&rt, "player") && has(&rt, "room-bubble"), "the active reaction shows over the picture");
        rooms::clear_room_clones();
        for _ in 0..20 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert_eq!(rooms::reaction_clones(), 0, "the player copied the active reaction on each frame");
    }

    /// The open room sheet reads the snapshot in place too: its chat and members are not copied on every frame.
    #[test]
    fn drawing_the_open_room_sheet_copies_no_snapshot_per_frame() {
        let mut rt = full_runtime(|s| {
            let mut snap = room_snapshot("guest", "joined", false, false, false);
            snap.chat = (0..100).map(|i| Line { from: "g".into(), name: "Ada".into(), text: format!("line {i}"), at: i }).collect();
            rooms::open(s);
            rooms::adopt(s, snap);
        }, false);
        assert!(has(&rt, "room-panel") && says(&rt, "line 99"), "the open sheet draws the room's chat");
        rooms::clear_snapshot_clones();
        for _ in 0..20 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert_eq!(rooms::snapshot_clones(), 0, "the room sheet copied the room snapshot on each frame");
    }

    /// The room's button is there only while a room is on; hidden controls build none, and shown ones build it, directly or in More.
    #[test]
    fn a_hidden_players_controls_build_no_room_button() {
        let mut rt = full_runtime_at(layout_size(), |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
        }, false);
        rt.update(|s, _| { if let Some(p) = &mut s.play { p.tv_controls_hidden = false; p.controls_pinned = true; } });
        settle(&mut rt);
        assert!(!has(&rt, "player-room") && take_room_buttons() == 0, "without a room there is no button for one");
        rt.update(|s, _| { let _ = rooms::adopt(s, room_snapshot("guest", "joined", false, false, false)); });
        rt.update(|s, _| { if let Some(p) = &mut s.play { p.tv_controls_hidden = true; } });
        settle(&mut rt);
        let _ = take_room_buttons();
        for _ in 0..4 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert_eq!(take_room_buttons(), 0, "the hidden player built its Watch together button every frame");
        assert!(!has(&rt, "player-room") && !has(&rt, "more-room") && !has(&rt, "player-more"), "the hidden player built no room control");
        rt.update(|s, _| { if let Some(p) = &mut s.play { p.tv_controls_hidden = false; p.controls_pinned = true; } });
        for _ in 0..3 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        if has(&rt, "player-room") {
            assert!(take_room_buttons() > 0, "a shown player builds its Watch together button");
            assert!(has(&rt, "player-room"));
        } else {
            assert!(has(&rt, "player-more"), "a full row carries Watch together behind More");
            let _ = take_room_buttons();
            press_key(&mut rt, "player-more");
            assert!(has(&rt, "more-room") && take_room_buttons() > 0, "the shown player's More builds Watch together");
        }
    }

    /// With no room, toast or controls, a player builds no empty room layer, shown or hidden; a room brings it back.
    #[test]
    fn a_player_with_no_room_builds_no_empty_room_layer() {
        let mut rt = full_runtime_at(layout_size(), |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
        }, false);
        rt.update(|s, _| { if let Some(p) = &mut s.play { p.tv_controls_hidden = true; } });
        settle(&mut rt);
        let _ = take_room_layers();
        for _ in 0..4 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert_eq!(take_room_layers(), 0, "the hidden player built its empty room layer every frame");
        assert!(!has(&rt, "room-panel"), "no empty room is mounted");
        rt.update(|s, _| { if let Some(p) = &mut s.play { p.tv_controls_hidden = false; p.controls_pinned = true; } });
        for _ in 0..3 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert_eq!(take_room_layers(), 0, "the shown player built its empty room layer every frame");
                assert!(!has(&rt, "player-room") && !has(&rt, "room-panel") && !has(&rt, "room-bubble"));
        rt.update(|s, _| { let _ = rooms::adopt(s, room_snapshot("guest", "joined", false, false, false)); });
        for _ in 0..4 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert!(take_room_layers() > 0, "a room brings the overlay layer back");
        assert!(has(&rt, "room-panel"));
    }

    /// On Home with nothing going on, none of the over-page layers is in the tree and no text leaf carries an inherited
    /// language cold (which defeats Rune's plain reuse and repaints every text on each scroll frame). The active
    /// language still reaches accessibility through the textless drag strip, and an open room sheet is drawn.
    #[test]
    fn home_carries_no_empty_layers_or_inherited_text_language() {
        let mut rt = full_runtime(|_| {}, false);
        let _ = take_room_layers();
        for _ in 0..4 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert_eq!(take_room_layers(), 0);
        for key in ["room-panel", "room-bubble", "room-layer", "rec-clash", "mv-chooser", "live-banner", "taken-scrim"] {
            assert!(!has(&rt, key), "Home mounts no empty {key}");
        }
        let texts = rt.core().tree.iter_present_nodes().filter(|n| n.text_spec().is_some()).count();
        assert!(texts > 0, "Home drew its text");
        let cold: Vec<String> = rt.core().tree.iter_present_nodes()
            .filter(|n| n.text_spec().is_some_and(|t| t.cold.get().is_some_and(|c| c.lang.is_some())))
            .map(|n| n.path.as_str().to_owned()).collect();
        assert!(cold.is_empty(), "Home text nodes carry an inherited language cold, so plain reuse cannot keep them: {cold:?}");
        let tag = crate::i18n::tag();
        assert!(rt.accessibility_tree().nodes.iter().any(|(_, node)| node.language() == Some(tag)), "Home still carries the active language tag");
        rt.update(|s, _| shown(s, room_snapshot("guest", "joined", false, false, false)));
        settle(&mut rt);
        assert!(has(&rt, "room-layer"), "an open room is drawn on Home");
        rt.update(|s, _| rooms::close(s));
        settle(&mut rt);
        assert!(!has(&rt, "room-layer"), "closing the room removes its layer");
    }

    /// While a film plays, the controls fade past their timeout; the Watch together button goes with them and
    /// returns when the controls are raised, including on a full row behind More.
    #[test]
    fn a_playing_film_hides_watch_together_when_its_controls_fade() {
        let mut rt = full_runtime_at(layout_size(), |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
            if let Some(p) = s.play.as_mut() {
                #[cfg(engine)]
                { p.video = Some(Box::new(AlwaysPlaying { surface: rune::NativeSurface::new() })); }
                #[cfg(not(engine))]
                {
                    let player = rune::Player::url("about:blank");
                    player.play();
                    p.player = Some(player);
                }
                p.opened = true;
                p.duration = 3_600.0;
                p.offset = 10.0;
                p.error = None;
                p.shown_until = 2.0;
                p.controls_pinned = false;
                p.tv_controls_hidden = false;
                p.scrub = None;
                p.player_menu = None;
                p.player_more = false;
                p.stats_open = false;
                p.streams_open = false;
            }
            s.clock = 10.0;
            let _ = rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
        }, false);
        assert!(rt.state.play.as_ref().is_some_and(|p| p.playing()), "the film is playing");
        assert!(!has(&rt, "player-room") && !has(&rt, "more-room") && !has(&rt, "player-more"), "the Watch together button is hidden with the faded controls");
        rt.update(|s, _| if let Some(p) = &mut s.play { p.shown_until = s.clock + 3.0; });
        settle(&mut rt);
        if has(&rt, "player-room") {
            assert!(has(&rt, "player-room"), "raising the controls brings the button back");
        } else {
            assert!(has(&rt, "player-more"), "raising the controls brings back the row with More");
            press_key(&mut rt, "player-more");
            assert!(has(&rt, "more-room"), "More carries Watch together again");
        }
    }

    /// While a room is on it has a button of the player's own on every layout, with a picture unlike the devices', lit while the
    /// sidebar is there, and behind More when the row is full.
    #[test]
    fn the_rooms_button_sits_in_the_players_controls_on_every_layout() {
        let (w, h) = layout_size();
        let lit = |side: bool| {
            let mut rt = full_runtime_at((w, h), |s| {
                s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
                rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
                rooms::show_side(s, side);
            }, false);
            let (key, e) = room_button(&mut rt);
            assert_eq!(e.help.as_deref(), Some("Watch together"));
            assert!(inside(e.rect, w, h), "the button stays inside the window: {:?}", e.rect);
            assert!(e.path.contains("player-bottom") || e.path.contains("player-more-sheet"), "in the player's controls: {}", e.path);
            for other in ["player-back", "player-top", "seek"].iter().filter(|_| e.path.contains("player-bottom")) {
                if let Some((r, _)) = rt.presented(*other) { assert!(!overlaps(e.rect, r), "the button must not cover {other}: {:?} vs {r:?}", e.rect); }
            }
            (key, e.fill.a)
        };
        // With less room beside it the button can go behind More, whose rows are filled otherwise.
        let (on, off) = (lit(true), lit(false));
        assert!(on.0 != off.0 || on.1 > off.1, "lit while the sidebar is there: {on:?} {off:?}");
        assert_ne!(icons::CHAT.body, icons::DEVICES.body);
        assert_ne!(icons::PEOPLE.body, icons::DEVICES.body);
    }

    /// Putting the sidebar away hands a remote back to the player's controls, which are up again, also where they had faded.
    #[test]
    fn putting_the_sidebar_away_returns_the_remote_to_the_controls() {
        let mut rt = full_runtime_at(layout_size(), |s| {
            s.play(crate::Playing { title: "Dune".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
        }, false);
        rt.update(|s, _| if let Some(p) = &mut s.play { p.tv_controls_hidden = true; p.shown_until = 0.0; p.controls_pinned = false; });
        settle(&mut rt);
        // A remote went into the room from its button first; the keys are the player's until then.
        if on_tv() { rt.update(|s, tx| open_room(s, tx, "player-room")); settle(&mut rt); }
        press_key(&mut rt, "room-close");
        assert!(!has(&rt, "room-panel") && has(&rt, "player-bottom"), "the controls are back");
        assert!(rt.core().focused_key().is_some_and(|k| k == "player-room" || k == "player-more" || k == "player-devices"), "on them: {:?}", rt.core().focused_key());
    }

    /// The devices popover leads to a room that is on, and closes for it.
    #[cfg(linked)]
    #[test]
    fn the_devices_popover_leads_to_the_room_that_is_on() {
        rooms::clear_sent();
        let sz = layout_size();
        let mut rt = full_runtime_at(sz, |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
            rooms::show_side(s, false);
            s.devices.open = true;
        }, false);
        assert!(says(&rt, crate::t!("Watch together")) && says(&rt, "2 here"), "it says who is there");
        assert!(!has(&rt, "room-start"), "and offers no second room");
        press_key(&mut rt, "devices-room");
        assert!(has(&rt, "room-panel") && !rt.state.devices.open);
        assert!(rooms::sent_log().is_empty(), "opening the room asks core nothing");
    }

    /// The room sheet's actions have their own glyphs, and Copy code only shows a tick while the copied word does.
    #[test]
    fn the_room_sheets_actions_have_fitting_glyphs_and_a_tick_only_after_copying() {
        assert!(std::ptr::eq(JOIN_GLYPH, &icons::ENTER));
        assert!(std::ptr::eq(SHARE_GLYPH, &icons::SHARE));
        assert!(std::ptr::eq(SEND_GLYPH, &icons::SEND));
        assert!(std::ptr::eq(COPY_GLYPH, &icons::COPY));
        assert!(std::ptr::eq(RETRY_GLYPH, &icons::RETRY));
        assert!(std::ptr::eq(copy_glyph(false), &icons::COPY) && std::ptr::eq(copy_glyph(true), &icons::CHECK));
        let mut rt = runtime(|s| unfolded(s, room_snapshot("host", "joined", false, false, false)));
        let copied = |rt: &Rt| rt.elements().iter().any(|e| e.key.as_deref() == Some("room-share-code") && e.label.as_deref() == Some("Invite copied"));
        assert!(!copied(&rt));
        press_key(&mut rt, "room-copy");
        assert!(rt.take_copy_request().is_some_and(|c| c.content().text().contains("ABCD2345")));
        assert!(copied(&rt) && std::ptr::eq(copy_glyph(rooms::copied(&rt.state)), &icons::CHECK));
        // The failed state's Try again button uses the Retry glyph, not a remote.
        let failed = runtime(|s| shown(s, room_snapshot("guest", "failed", false, false, false)));
        assert!(has(&failed, "room-retry") && says(&failed, "Couldn't reach the host."));
    }

}
