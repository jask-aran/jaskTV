//! Watch together on the screen: the Watch together pill on a title page, the sheet and panel over the page and
//! player, and the chat, reactions and badges beside the picture. One order of words and controls on a computer, a
//! phone and a TV; the phone puts the sheet over the picture, a TV puts it at the side where the remote reaches it,
//! and a computer keeps it beside the content. Core's room is in rooms.rs; this file only draws and presses.

use super::*;
use crate::rooms::{Snapshot, View};
use crate::rooms::{self, Own, Stage};
use rune::{Cx, ScrollSpec};

/// The words on the title page's Watch together pill, and whether a room is open: shared with the page's room estimate.
pub(super) fn title_words(s: &State) -> (String, bool) {
    rooms::with_snapshot(|snap| {
        let words = if snap.open && !snap.code.is_empty() { format!("Room · {}", snap.code) } else { "Watch together".into() };
        (words, snap.open)
    })
}

/// The title page's Watch together pill. It opens the sheet without asking core anything.
pub(crate) fn title_button(s: &State) -> El {
    let (words, open) = title_words(s);
    let est = 70.0 + words.chars().count() as f32 * 9.0;
    let base = super::title_action(s, "watch-together", &words, &icons::DEVICES, open)
        .on_press(|s: &mut State, tx: &mut Tx| open_room(s, tx, "watch-together"));
    super::title_growth_slot(s, "watch-together", est.min(if on_tv() { 230.0 } else { 260.0 }), base)
}

const JOIN_GLYPH: &'static rune::Icon = &icons::ENTER;
const SHARE_GLYPH: &'static rune::Icon = &icons::SHARE;
const SEND_GLYPH: &'static rune::Icon = &icons::SEND;
const COPY_GLYPH: &'static rune::Icon = &icons::COPY;
const RETRY_GLYPH: &'static rune::Icon = &icons::RETRY;

/// Copy code has a tick only once it was copied.
fn copy_glyph(copied: bool) -> &'static rune::Icon { if copied { &icons::CHECK } else { COPY_GLYPH } }

pub(crate) fn open_room(s: &mut State, tx: &mut Tx, from: &'static str) {
    rooms::open(s);
    rooms::opened_from(from);
    if on_tv() || tx.focus_visible() { tx.focus_when_shown("room-close", true); }
}

/// The sheet or side panel when it is open, over whatever page or player is beneath. None when closed.
pub(crate) fn room_layer(s: &State, w: f32, h: f32) -> Option<El> {
    if !rooms::is_open(s) { return None; }
    let phone = phone_layout() && !on_tv();
    let tv = on_tv();
    let close = if tv { tv_metrics::DL_CLOSE } else if phone { TOUCH } else { 34.0 };
    let mut body = col().key("room-body").w_full().min_h(0.0).shrink().gap(if tv { 8.0 } else { 10.0 })
        .px(if phone { 16.0 } else if tv { 14.0 } else { 18.0 })
        .py(if phone { 14.0 } else if tv { 14.0 } else { 16.0 })
        .scroll(ScrollSpec::default()).scroll_edge_fade(12.0);
    if phone {
        body = body.child(el().w_full().h(4.0).py(4.0).center().child(el().w(44.0).h(4.0).radius(2.0).fill(white(0.35))));
    }
    body = body.child(row().w_full().items_center().gap(10.0)
        .child(icon(&icons::DEVICES, if tv { 17.0 } else { 20.0 }).color(Color::WHITE))
        .child(label("Watch together", if tv { tv_metrics::SETTINGS_TITLE } else { 16.0 }, 700.0, Color::WHITE).truncate().grow(1.0).shrink())
        .child(el().key("room-close").size(close, close).radius(close / 2.0).center().fill(white(0.07)).hover_fill(white(0.16))
            .label("Close Watch together").help("Close").cursor(Cursor::Pointer).focusable(true).press_on_return().tv().focus_fill(white(0.18))
            .autofocus().on_press(|s: &mut State, tx: &mut Tx| rooms::close_sheet(s, tx)).child(icon(&icons::CLOSE, 15.0).color(Color::WHITE))));
    body = body.children(room_body(s, tv));
    let panel = col().key("room-panel").w(if phone { w } else if tv { (w * 0.44).clamp(380.0, 470.0) } else { 424.0 })
        .fill(c(0x141312)).radius(if phone { 24.0 } else { 0.0 }).border(1.0, white(0.14));
    let panel = if phone {
        panel.max_h((h * 0.82).max(260.0)).pin(Some(0.0), None, Some(0.0), Some(0.0))
    } else {
        panel.h(h).pin(None, Some(0.0), Some(0.0), Some(0.0))
    };
    let panel = glass_sheet(panel, 36.0, 0.58).tv_scope().role("dialog").label("Watch together").modal(true, rooms::close)
        .on_background_press(|_: &mut State| {}).directional_focus().child(body);
    let mut root = el().key("room-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).w_full().h_full();
    if phone {
        root = root.child(el().key("room-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.38)).on_press(|s: &mut State| rooms::close(s)));
    } else {
        root = root.child(el().key("room-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(black(0.36)).on_press(|s: &mut State| rooms::close(s)));
    }
    Some(root.child(panel))
}

fn room_body(s: &State, tv: bool) -> Vec<El> {
    rooms::with_room(|u| room_body_of(s, u, tv))
}

fn room_body_of(s: &State, u: &rooms::Ui, tv: bool) -> Vec<El> {
    let stage = rooms::stage_of(u);
    let snap = &u.snapshot;
    let copied = u.copied_at.is_some_and(|at| s.clock - at < 2.0);
    let mut out = Vec::new();
    if let Some(note) = &u.notice {
        out.push(label(note.clone(), if tv { tv_metrics::BODY } else { 13.0 }, 500.0, c(0xFFB4A8)).wrap().w_full().key("room-notice"));
    }
    match stage {
        Stage::Off => out.extend(off_body(s, tv)),
        Stage::Join => out.extend(join_body(s, tv)),
        Stage::Starting => out.push(label("Starting a room…", if tv { tv_metrics::BODY } else { 14.0 }, 500.0, white(0.8)).key("room-state").wrap()),
        Stage::Waiting => {
            out.push(code_row(snap, copied, tv));
            out.push(label("Waiting for the host to let you in.", if tv { tv_metrics::BODY } else { 14.0 }, 500.0, Color::WHITE).key("room-state").wrap());
            out.push(pill("room-leave", "Leave room", &icons::CLOSE, false, |s, tx| rooms::leave_room(s, tx)));
        }
        Stage::Connecting => {
            out.push(code_row(snap, copied, tv));
            out.push(label("Joining the room…", if tv { tv_metrics::BODY } else { 14.0 }, 500.0, Color::WHITE).key("room-state").wrap());
            out.push(pill("room-leave", "Leave room", &icons::CLOSE, false, |s, tx| rooms::leave_room(s, tx)));
        }
        Stage::Reconnecting => {
            out.push(code_row(snap, copied, tv));
            let words = snap.error.clone().unwrap_or_else(|| "Reconnecting to the host…".into());
            out.push(label(words, if tv { tv_metrics::BODY } else { 14.0 }, 500.0, Color::WHITE).key("room-state").wrap());
            out.push(pill("room-leave", "Leave room", &icons::CLOSE, false, |s, tx| rooms::leave_room(s, tx)));
        }
        Stage::Refused => {
            let words = snap.error.clone().or_else(|| snap.refusal.clone()).unwrap_or_else(|| "The host didn't let you in.".into());
            out.push(label(words, if tv { tv_metrics::BODY } else { 14.0 }, 500.0, Color::WHITE).key("room-state").wrap());
            out.push(pill("room-leave", "Close", &icons::CLOSE, false, |s, tx| rooms::leave_room(s, tx)));
        }
        Stage::Failed => {
            let words = snap.error.clone().unwrap_or_else(|| "Couldn't join the room.".into());
            let code = snap.code.clone();
            out.push(label(words, if tv { tv_metrics::BODY } else { 14.0 }, 500.0, Color::WHITE).key("room-state").wrap());
            if !code.is_empty() {
                out.push(pill("room-retry", "Try again", RETRY_GLYPH, true, move |s, tx| {
                    s.pair_code_edit = rune::TextEdit::new(&code);
                    rooms::join_room(s, tx);
                }));
            }
            out.push(pill("room-leave", "Close", &icons::CLOSE, false, |s, tx| rooms::leave_room(s, tx)));
        }
        Stage::Ended => {
            let words = if snap.role == "host" { "You ended the room." } else { "Host ended the room." };
            out.push(label(words, if tv { tv_metrics::BODY } else { 14.0 }, 500.0, Color::WHITE).key("room-state").wrap());
            out.push(pill("room-leave", "Back", &icons::BACK, false, |s, tx| rooms::leave_room(s, tx)));
        }
        Stage::InRoom => out.extend(in_room_body(s, u, copied, tv)),
    }
    out
}

fn off_body(s: &State, tv: bool) -> Vec<El> {
    let mut out = vec![
        label("Everyone plays their own copy and stays in step.", if tv { tv_metrics::BODY } else { 14.0 }, 400.0, white(0.78)).wrap().w_full(),
    ];
    out.push(pill("room-start", "Start a room", &icons::PLUS, true, |s, tx| rooms::start_room(s, tx)));
    out.push(el().w_full().h(1.0).fill(white(0.10)));
    out.push(pill("room-join-open", "Join with a code", JOIN_GLYPH, false, |s: &mut State, tx: &mut Tx| rooms::show_join(s, tx)));
    let _ = s;
    out
}

fn join_body(s: &State, tv: bool) -> Vec<El> {
    let mut out = Vec::new();
    out.push(label("Join by code", if tv { tv_metrics::BODY } else { 14.0 }, 600.0, Color::WHITE).key("room-join-label"));
    // A remote can't type into an inline field: on a TV, OK opens the TV keyboard for the room code, as every other field does.
    let code = s.pair_code_edit.text.as_str();
    let field: El = if tv {
        row().key("room-code-input").label("Room code").grow(1.0).shrink().min_w(0.0).h(44.0).items_center().cursor(Cursor::Pointer)
            .help("Edit with the on-screen keyboard").tv()
            .on_press(|s: &mut State| s.open_tv_keyboard("room-code-input"))
            .child(label(if code.is_empty() { "ABCD23".to_string() } else { code.to_string() }, 15.0, 600.0,
                if code.is_empty() { c(0x9A9693) } else { Color::WHITE }).truncate().grow(1.0).shrink())
            .child(icon(&icons::PENCIL, 14.5).color(white(0.55)))
    } else {
        text_input(&s.pair_code_edit, TextStyle::new(16.0, 600.0))
            .key("room-code-input").label("Room code").placeholder("ABCD23", c(0x9A9693)).color(Color::WHITE)
            .single_line().max_len(16).grow(1.0).shrink().min_w(0.0).on_edit(|s: &mut State| &mut s.pair_code_edit)
            .on_submit(|s: &mut State, tx: &mut Tx| rooms::join_room(s, tx))
    };
    out.push(glass_live_art(row().w_full().h(if tv { 44.0 } else { 48.0 }).px(14.0).radius(12.0).items_center(), 24.0)
        .child(field));
    out.push(row().w_full().gap(10.0).items_center().flex_wrap()
        .child(pill("room-join", "Join", JOIN_GLYPH, true, |s, tx| rooms::join_room(s, tx)))
        .child(pill("room-join-back", "Back", &icons::BACK, false, |s, tx| {
            rooms::show_join_off(s, tx);
        })));
    out
}

fn code_row(snap: &Snapshot, copied: bool, tv: bool) -> El {
    let code = if snap.code.is_empty() { "—".to_string() } else { snap.code.clone() };
    let size = if tv { 18.0 } else if phone_layout() { 24.0 } else { 22.0 };
    row().key("room-code-row").w_full().items_center().gap(10.0).flex_wrap()
        .child(col().gap(2.0).child(label("Room code", if tv { tv_metrics::CAPTION } else { 11.5 }, 500.0, white(0.55)))
            .child(label(code, size, 800.0, Color::WHITE).key("room-code").tv().tv_inner_ring().label("Room code")))
        .child(el().grow(1.0))
        .child(pill("room-copy", if copied { "Copied" } else { "Copy code" }, copy_glyph(copied), false,
            |s, tx| copy_code(s, tx, false)))
        .child(pill("room-share-code", "Share invite", SHARE_GLYPH, false,
            |s, tx| copy_code(s, tx, true)))
}

fn copy_code(s: &mut State, tx: &mut Tx, invite: bool) {
    let code = rooms::snapshot(s).code;
    let text = if invite { rooms::invite_text(&code) } else { code };
    tx.copy(text);
    // The word Copied stays two seconds; rooms::poll clears it as the page's clock moves.
    rooms::mark_copied(s);
}

/// Whether the room says this device has no copy of its title (`none` is the reported lack of a copy).
fn has_none(snap: &Snapshot) -> bool {
    snap.view.as_ref().and_then(|v| v.members.iter().find(|m| m.id == snap.you)).is_some_and(|m| m.has.as_str() == "none")
}

fn own_has_none() -> bool { rooms::with_room(|u| has_none(&u.snapshot)) }

fn in_room_body(s: &State, u: &rooms::Ui, copied: bool, tv: bool) -> Vec<El> {
    let snap = &u.snapshot;
    let Some(v) = &snap.view else {
        return vec![label("No room is open.", if tv { tv_metrics::BODY } else { 14.0 }, 500.0, Color::WHITE).key("room-state")];
    };
    let host = snap.role == "host";
    let mut out = Vec::new();
    out.push(code_row(snap, copied, tv));
    // Who paused and what the room is doing.
    let title = if v.title.is_empty() { "Nothing playing yet" } else { v.title.as_str() };
    let playback_words = if let Some(m) = &v.playback.media {
        let live = m.kind == "live";
        let state = if live { "Live" } else if v.playback.playing { "Playing" } else { "Paused" };
        format!("{state} · {} · {title}", rooms::clock_text(v.playback.at_ms))
    } else { title.to_string() };
    out.push(col().w_full().gap(3.0)
        .child(label(playback_words, if tv { tv_metrics::BODY } else { 14.0 }, 600.0, Color::WHITE).wrap().key("room-playback"))
        .child(label(rooms::actor_line(v), if tv { tv_metrics::CAPTION } else { 12.5 }, 500.0, white(0.72)).wrap().key("room-actor")));
    if !rooms::may_control(snap) || v.host_only && !host {
        out.push(row().key("room-locked").w_full().items_center().gap(7.0)
            .child(icon(&icons::LOCK, 15.0).color(c(0xF5C518)))
            .child(label(format!("Only {} can control", rooms::host_name(v)), if tv { tv_metrics::BODY } else { 13.0 }, 500.0, c(0xF5C518)).truncate().shrink()));
    }
    // This device's copy against the room's: own, another version nudged in time, missing, or the host's stream.
    match rooms::situation_in(u, s) {
        Own::OtherVersion(words) => out.push(notice_row("room-version", &words, c(0xF5C518), tv)),
        // Only a room that says this device has no copy may call it missing; another open title is not a missing source.
        Own::Missing if has_none(snap) => out.push(notice_row("room-version", "Not in your sources. Stay in the room?", c(0xF5C518), tv)),
        Own::HostStream => out.push(notice_row("room-version", "Watching the host's stream.", white(0.82), tv)),
        _ => {}
    }
    out.push(members_section(v, snap, tv));
    if host && !snap.knocks.is_empty() {
        out.push(label(format!("Wants to join ({})", snap.knocks.len()), if tv { tv_metrics::CONTROL_LABEL } else { 13.0 }, 600.0, Color::WHITE).key("room-knocks"));
        for k in &snap.knocks {
            let ask = k.ask.clone();
            let ask_no = k.ask.clone();
            out.push(row().key(format!("room-knock-{}", k.ask)).w_full().items_center().gap(8.0).flex_wrap()
                .child(col().grow(1.0).shrink().min_w(0.0).child(label(if k.from.name.is_empty() { "Someone".into() } else { k.from.name.clone() },
                    if tv { tv_metrics::BODY } else { 13.5 }, 600.0, Color::WHITE).truncate())
                    .child(label(if k.device.is_empty() { "wants to join".into() } else { format!("{} · wants to join", k.device) },
                        if tv { tv_metrics::CAPTION } else { 11.5 }, 400.0, white(0.6)).truncate()))
                .child(pill_with(format!("room-allow-{}", k.ask), "Let in", &icons::CHECK, true, move |s, tx| rooms::answer_knock(s, &ask, true, tx)))
                .child(pill_with(format!("room-deny-{}", k.ask), "No", &icons::CLOSE, false, move |s, tx| rooms::answer_knock(s, &ask_no, false, tx))));
        }
    }
    if let Some(m) = &v.playback.media {
        if m.kind == "live" {
            out.push(col().w_full().key("room-live").gap(2.0)
                .child(label("Shared live", if tv { tv_metrics::CAPTION } else { 11.5 }, 600.0, white(0.6)))
                .child(label(m.title.clone(), if tv { tv_metrics::BODY } else { 14.0 }, 600.0, Color::WHITE).wrap()));
        }
    }
    if host {
        let live_now = s.play.as_ref().is_some_and(|p| p.is_live());
        if live_now {
            out.push(pill("room-live-share", "Send this live to the room", &icons::LIVE, false, |s, tx| rooms::share_live(s, tx)));
        }
        out.push(el().w_full().h(1.0).fill(white(0.10)));
        out.push(host_section(s, snap, v, tv));
    } else if v.sharing.on {
        let has_own = matches!(rooms::situation_in(u, s), rooms::Own::Own | rooms::Own::OtherVersion(_));
        if rooms::host_stream_playable() && has_own && snap.media.as_ref().is_some_and(|m| !m.url.is_empty()) {
            out.push(pill("room-watch-host", "Watch the host's stream", &icons::LIVE, false, |s, _| rooms::watch_host_stream(s)));
        }
        if let Some(share) = &snap.share {
            if !share.words.is_empty() {
                out.push(label(share.words.clone(), if tv { tv_metrics::CAPTION } else { 12.0 }, 400.0, white(0.62)).wrap().key("room-sharing"));
            }
        }
    }
    out.extend(chat_section(s, snap, tv));
    let reaction = u.reaction.as_ref().filter(|_| u.reaction_at.is_some_and(|at| s.clock - at < 4.0));
    out.extend(reactions_section(reaction, tv));
    out.push(pill("room-leave", if host { "End room" } else { "Leave room" }, &icons::CLOSE, false, |s, tx| rooms::leave_room(s, tx)));
    out
}

fn notice_row(key: &str, words: &str, ink: Color, tv: bool) -> El {
    row().key(key.to_string()).w_full().items_center().gap(7.0).px(10.0).py(7.0).radius(10.0).fill(white(0.07))
        .child(icon(&icons::INFO, if tv { 14.0 } else { 15.0 }).color(ink))
        .child(label(words, if tv { tv_metrics::BODY } else { 13.0 }, 500.0, ink).wrap().grow(1.0).shrink())
}

fn members_section(v: &View, snap: &Snapshot, tv: bool) -> El {
    let mut list = col().w_full().key("room-members").gap(if tv { 4.0 } else { 5.0 });
    list = list.child(label(format!("In the room ({}/8)", v.members.len()), if tv { tv_metrics::CONTROL_LABEL } else { 13.0 }, 600.0, Color::WHITE));
    for m in &v.members {
        let mut row0 = row().key(format!("room-member-{}", m.id)).w_full().items_center().gap(8.0)
            .child(label(m.name.clone(), if tv { tv_metrics::BODY } else { 13.0 }, if m.host { 700.0 } else { 500.0 }, Color::WHITE).truncate().shrink());
        if m.host { row0 = row0.child(label("Host", if tv { tv_metrics::CAPTION } else { 11.0 }, 700.0, c(F5_CARD_GOLD))); }
        if m.id == snap.you { row0 = row0.child(label("You", if tv { tv_metrics::CAPTION } else { 11.0 }, 600.0, white(0.62))); }
        if !m.here { row0 = row0.child(label("Reconnecting", if tv { tv_metrics::CAPTION } else { 11.0 }, 500.0, c(0xF5C518))); }
        row0 = row0.child(el().grow(1.0)).child(label(rooms::has_word(&m.has), if tv { tv_metrics::CAPTION } else { 11.5 }, 400.0, white(0.64)).truncate());
        list = list.child(row0);
    }
    list
}

fn host_section(s: &State, snap: &Snapshot, v: &View, tv: bool) -> El {
    let mut col0 = col().w_full().key("room-host").gap(8.0);
    let host_only = v.host_only;
    col0 = col0.child(setting_row("room-host-only", "Only I can control playback", if host_only { "On" } else { "Off" }, host_only,
        move |s| rooms::set_host_only(s, !host_only)));
    let sharing = v.sharing.on;
    col0 = col0.child(setting_row("room-share", "Send my stream", if sharing { "On" } else { "Off" }, sharing,
        move |s| rooms::set_sharing(s, !sharing)));
    if let Some(share) = &snap.share {
        if sharing || share.on {
            let mut words = share.words.clone();
            if share.watching > 0 {
                words = format!("Sending to {} guest{} · {words}", share.watching, if share.watching == 1 { "" } else { "s" });
            }
            if !words.is_empty() {
                col0 = col0.child(label(words, if tv { tv_metrics::CAPTION } else { 12.0 }, 400.0, white(0.68)).wrap().key("room-share-words"));
            }
        }
    }
    col0
}

fn unavailable_row(key: &str, name: &str, value: &str, tv: bool) -> El {
    row().key(key.to_string()).w_full().h(if tv { tv_metrics::CTX_ROW_H } else { 44.0 }).px(12.0).gap(8.0)
        .radius(if tv { 8.0 } else { 10.0 }).items_center().fill(white(0.04))
        .help(format!("{name}: {value}"))
        .child(label(name, if tv { tv_metrics::BODY } else { 13.5 }, 500.0, white(0.5)).truncate().grow(1.0).shrink())
        .child(label(value, if tv { tv_metrics::BODY } else { 12.5 }, 600.0, white(0.45)).shrink())
}

fn setting_row(key: &str, name: &str, value: &str, on: bool, press: impl Fn(&mut State) + 'static) -> El {
    let tv = on_tv();
    row().key(key.to_string()).w_full().h(if tv { tv_metrics::CTX_ROW_H } else { 44.0 }).px(if tv { 12.0 } else { 12.0 }).gap(8.0)
        .radius(if tv { 8.0 } else { 10.0 }).items_center().cursor(Cursor::Pointer).fill(white(0.07)).hover_fill(white(0.14))
        .focusable(true).press_on_return().tv().tv_inner_ring().focus_fill(white(0.16)).help(format!("{name}: {value}"))
        .on_press(move |s: &mut State| press(s))
        .child(label(name, if tv { tv_metrics::BODY } else { 13.5 }, 500.0, Color::WHITE).truncate().grow(1.0).shrink())
        .child(label(value, if tv { tv_metrics::BODY } else { 12.5 }, 600.0, if on { c(F5_CARD_GOLD) } else { white(0.64) }).shrink())
}

const F5_CARD_GOLD: u32 = 0xF5C518;

fn chat_section(s: &State, snap: &Snapshot, tv: bool) -> Vec<El> {
    let mut out = Vec::new();
    out.push(el().w_full().h(1.0).fill(white(0.10)));
    out.push(row().w_full().items_center().gap(8.0)
        .child(label("Chat", if tv { tv_metrics::CONTROL_LABEL } else { 13.0 }, 600.0, Color::WHITE).grow(1.0))
        .child(label("Kept only while the room is open", if tv { tv_metrics::CAPTION } else { 11.0 }, 400.0, white(0.5)).truncate().shrink()));
    let lines: Vec<El> = snap.chat.iter().rev().take(40).rev().enumerate().map(|(i, l)| {
        let name = if l.name.is_empty() { "Someone" } else { l.name.as_str() };
        label(format!("{name}: {}", l.text), if tv { tv_metrics::CAPTION } else { 12.5 }, 400.0, white(0.84))
            .wrap().w_full().key(format!("room-chat-{i}"))
    }).collect();
    if lines.is_empty() && snap.chat.is_empty() {
        out.push(label("No messages yet.", if tv { tv_metrics::CAPTION } else { 12.0 }, 400.0, white(0.5)).key("room-chat-empty"));
    } else {
        out.push(col().key("room-chat-list").w_full().max_h(if tv { 150.0 } else { 180.0 }).gap(3.0).scroll(ScrollSpec::default()).children(lines));
    }
    if tv {
        let mut quick = row().w_full().gap(6.0).items_center().flex_wrap();
        for (i, words) in rooms::QUICK_LINES.iter().enumerate() {
            let text = words.to_string();
            quick = quick.child(pill_with(format!("room-quick-{i}"), words, &icons::LIVE, false, move |s, _| rooms::send_chat(s, &text)));
        }
        out.push(quick);
    } else {
        let field = text_input(&s.approve_code_edit, TextStyle::new(13.5, 400.0)).key("room-chat-input")
            .label("Message the room").placeholder("Message the room", c(0x8A8886)).color(Color::WHITE)
            .single_line().max_len(500).grow(1.0).shrink().min_w(0.0)
            .on_edit(|s: &mut State| &mut s.approve_code_edit).on_submit(|s: &mut State, _tx| rooms::send_chat_field(s));
        out.push(row().w_full().gap(8.0).items_center()
            .child(glass_live_art(row().h(if phone_layout() { TOUCH } else { 42.0 }).px(12.0).radius(12.0).items_center().grow(1.0).shrink().min_w(0.0), 24.0)
                .child(field))
            .child(pill("room-chat-send", "Send", SEND_GLYPH, true, |s, _| rooms::send_chat_field(s))));
    }
    out
}

fn reactions_section(reaction: Option<&crate::rooms::Reaction>, tv: bool) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(r) = reaction {
        let name = if r.name.is_empty() { "Someone" } else { r.name.as_str() };
        out.push(row().w_full().items_center().gap(7.0).px(10.0).py(6.0).radius(10.0).fill(white(0.07))
            .child(label(format!("{name}: {}", rooms::react_words(&r.what)), if tv { tv_metrics::BODY } else { 13.0 }, 600.0, Color::WHITE).key("room-reaction").truncate()));
    }
    out.push(label("Reactions", if tv { tv_metrics::CONTROL_LABEL } else { 13.0 }, 600.0, Color::WHITE));
    let mut row0 = row().w_full().gap(if tv { 6.0 } else { 7.0 }).items_center().flex_wrap();
    for what in rooms::REACTIONS {
        let label_w = rooms::react_words(what);
        let w = what.to_string();
        row0 = row0.child(el().key(format!("room-react-{what}")).h(if tv { 38.0 } else { 38.0 }).px(if tv { 10.0 } else { 11.0 }).radius(19.0)
            .center().fill(white(0.08)).hover_fill(white(0.18)).border(1.0, white(0.14)).cursor(Cursor::Pointer)
            .focusable(true).press_on_return().tv().focus_fill(white(0.20)).label(label_w).help(label_w)
            .on_press(move |s: &mut State| rooms::react(s, &w))
            .child(label(label_w, if tv { tv_metrics::BODY } else { 12.5 }, 600.0, Color::WHITE)));
    }
    out.push(row0);
    out
}

fn pill(key: &str, words: &str, glyph: &'static rune::Icon, primary: bool, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let tv = on_tv();
    let h = if tv { tv_metrics::TITLE_PILL_H } else { 42.0 };
    let mut base = row().key(key.to_string()).h(h).px(if tv { 14.0 } else { 15.0 }).gap(if tv { 7.0 } else { 7.0 }).radius(h / 2.0)
        .items_center().cursor(Cursor::Pointer).focusable(true).press_on_return().tv().tv_inner_ring()
        .on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
        .help(words.to_owned());
    base = if primary {
        base.fill(Color::WHITE).hover_fill(white(0.88)).focus_fill(black(0.12))
            .child(icon(glyph, if tv { 15.0 } else { 17.0 }).color(Color::BLACK))
            .child(label(words, if tv { tv_metrics::BODY } else { 13.5 }, 700.0, Color::BLACK).truncate())
    } else {
        let b = if tv { base.fill(white(0.10)).border(1.0, white(0.18)) } else { glass_live_art(base, 24.0) };
        b.hover_fill(white(0.16)).focus_fill(white(0.18))
            .child(icon(glyph, if tv { 15.0 } else { 17.0 }).color(Color::WHITE))
            .child(label(words, if tv { tv_metrics::BODY } else { 13.5 }, 600.0, Color::WHITE).truncate())
    };
    base
}

fn pill_with(key: String, words: &str, glyph: &'static rune::Icon, primary: bool, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    pill(&key, words, glyph, primary, press)
}

#[cfg(test)]
thread_local! {
    static ROOM_BUTTONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ROOM_LAYERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times the player's Watch together button was built since the last call.
#[cfg(test)]
pub(crate) fn take_room_buttons() -> usize { ROOM_BUTTONS.with(|c| c.replace(0)) }

/// How many times the player's room layer was built since the last call.
#[cfg(test)]
pub(crate) fn take_room_layers() -> usize { ROOM_LAYERS.with(|c| c.replace(0)) }

/// Notes that the player's Watch together button was built, for the hidden-controls test.
pub(crate) fn note_room_button() {
    #[cfg(test)]
    ROOM_BUTTONS.with(|c| c.set(c.get() + 1));
}

/// The room's overlays on the player: the chat and reactions beside (TV, computer) or over (phone) the picture, and
/// the pause/seek toast and version nudge. None when none of those is there to draw; the room button itself lives
/// among the player's own controls.
pub(crate) fn player_chrome(s: &State, w: f32, h: f32, safe: [f32; 4], playing: bool, live: bool) -> Option<El> {
    let phone = phone_layout() && !on_tv();
    let tv = on_tv();
    let layer_open = rooms::is_open(s);
    let out = rooms::with_chrome(s, |chrome| {
        let in_room = chrome.in_room;
        // No empty full-size layer over the picture: something must actually go in it.
        if chrome.toast.is_none() && !(in_room && !layer_open) { return None; }
        let mut root = el().key("player-room-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).w_full().h_full();
        let top = (safe[0] + 12.0).max(16.0);
        let right = (safe[1] + 14.0).max(16.0);
        if let Some(text) = chrome.toast {
            root = root.child(row().key("room-toast").pin(Some((safe[3] + 16.0).max(16.0)), Some(top + 48.0), None, None)
                .h(if tv { 34.0 } else { 32.0 }).px(12.0).gap(6.0).radius(10.0).items_center().fill(black(0.62)).border(1.0, white(0.16))
                .child(icon(&icons::PAUSE, 14.0).color(Color::WHITE))
                .child(label(text, if tv { tv_metrics::BODY } else { 12.5 }, 600.0, Color::WHITE).truncate()));
        }
        if in_room && !layer_open {
            match chrome.situation {
                Own::OtherVersion(words) => {
                    let nudge = words;
                    root = root.child(row().key("room-nudge").pin(Some((safe[3] + 16.0).max(16.0)), Some(top + 90.0), None, None)
                        .max_w((w * 0.5).clamp(220.0, 420.0)).px(11.0).py(6.0).radius(10.0).fill(black(0.62)).border(1.0, white(0.16))
                        .child(label(nudge, if tv { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0xF5C518)).wrap()));
                }
                Own::Missing if own_has_none() => {
                    root = root.child(row().key("room-nudge").pin(Some((safe[3] + 16.0).max(16.0)), Some(top + 90.0), None, None)
                        .max_w((w * 0.5).clamp(220.0, 420.0)).px(11.0).py(6.0).radius(10.0).fill(black(0.62)).border(1.0, white(0.16))
                        .child(label("Not in your sources. Stay in the room?", if tv { tv_metrics::CAPTION } else { 12.0 }, 500.0, c(0xF5C518)).wrap()));
                }
                _ => {}
            }
            if let Some(title) = chrome.live_title {
                root = root.child(row().key("room-live-badge").pin(Some((safe[3] + 16.0).max(16.0)), Some(top + 90.0), None, None)
                    .px(11.0).py(6.0).radius(10.0).gap(6.0).items_center().fill(black(0.62)).border(1.0, white(0.16))
                    .child(icon(&icons::LIVE, 14.0).color(Color::WHITE))
                    .child(label(format!("Shared live · {title}"), if tv { tv_metrics::CAPTION } else { 12.0 }, 600.0, Color::WHITE).truncate()));
            }
            if tv || !phone {
                // At the side on a TV and a computer: a narrow column that keeps the picture whole.
                let side_w = if tv { (w * 0.29).clamp(240.0, 300.0) } else { 288.0 };
                let side = rooms::with_snapshot(|snap| side_chat(snap, side_w, h, tv));
                root = root.child(side.pin(None, Some(top + 52.0), Some(right), Some(90.0)));
            } else {
                // Over the lower edge of a phone's picture, with a drag handle; the sheet opens for more.
                let over = rooms::with_snapshot(|snap| bottom_chat(snap, w, h, safe));
                root = root.child(over.pin(Some(12.0), None, Some(12.0), Some((safe[2] + 86.0).max(86.0))));
            }
            if let Some(r) = chrome.reaction {
                let name = if r.name.is_empty() { "Someone" } else { r.name.as_str() };
                // On a phone it pins to the left edge near the top; beside a TV or computer picture it pins to the right
                // edge only, so its width is its own label and not a bar across the picture.
                let bubble = row().key("room-reaction-bubble").pin(
                    if phone { Some((safe[3] + 16.0).max(16.0)) } else { None },
                    if phone { Some(top + 46.0) } else { None },
                    if phone { None } else { Some(right + 8.0) },
                    if phone { None } else { Some((h * 0.5).max(90.0)) })
                    .px(10.0).py(6.0).radius(12.0).fill(black(0.62)).border(1.0, white(0.16))
                    .child(label(format!("{name}: {}", rooms::react_words(&r.what)), if tv { tv_metrics::CAPTION } else { 12.5 }, 600.0, Color::WHITE));
                root = root.child(bubble);
            }
        }
        let _ = (playing, live);
        Some(root)
    });
    #[cfg(test)]
    if out.is_some() { ROOM_LAYERS.with(|c| c.set(c.get() + 1)); }
    out
}

fn side_chat(snap: &Snapshot, width: f32, h: f32, tv: bool) -> El {
    let mut c0 = col().key("room-side").w(width).max_h((h * 0.62).max(150.0)).gap(7.0).px(10.0).py(9.0).radius(14.0)
        .fill(black(0.55)).border(1.0, white(0.14));
    if let Some(v) = &snap.view {
        let n = v.members.iter().filter(|m| m.here).count();
        c0 = c0.child(row().w_full().items_center().gap(6.0)
            .child(icon(&icons::DEVICES, 14.0).color(Color::WHITE))
            .child(label(format!("{n} here · {}", v.code), if tv { tv_metrics::CAPTION } else { 12.0 }, 600.0, Color::WHITE).truncate().grow(1.0).shrink()));
        c0 = c0.child(label(rooms::actor_line(v), if tv { tv_metrics::CAPTION } else { 11.5 }, 400.0, white(0.66)).truncate().key("room-side-actor"));
    }
    // Reactions the remote picks from.
    let mut reactions = row().w_full().gap(5.0).items_center().flex_wrap();
    for what in rooms::REACTIONS {
        let w = what.to_string();
        let words = rooms::react_words(what);
        reactions = reactions.child(el().key(format!("room-react-{what}")).h(if tv { 34.0 } else { 30.0 }).px(9.0).radius(16.0)
            .center().fill(white(0.10)).hover_fill(white(0.18)).border(1.0, white(0.14)).cursor(Cursor::Pointer)
            .focusable(true).press_on_return().tv().focus_fill(white(0.22)).label(words).help(words)
            .on_press(move |s: &mut State| rooms::react(s, &w))
            .child(label(words, if tv { 12.0 } else { 11.5 }, 600.0, Color::WHITE)));
    }
    c0 = c0.child(reactions);
    let recent: Vec<_> = snap.chat.iter().rev().take(6).collect();
    if !recent.is_empty() {
        let mut bubbles = col().w_full().gap(4.0).key("room-side-chat");
        for (i, l) in recent.into_iter().rev().enumerate() {
            let name = if l.name.is_empty() { "Someone" } else { l.name.as_str() };
            bubbles = bubbles.child(label(format!("{name}: {}", l.text), if tv { tv_metrics::CAPTION } else { 11.5 }, 400.0, white(0.86))
                .wrap().w_full().key(format!("room-side-chat-{i}")));
        }
        c0 = c0.child(bubbles);
    }
    if tv {
        let mut quick = row().w_full().gap(5.0).items_center().flex_wrap();
        for (i, words) in rooms::QUICK_LINES.iter().enumerate() {
            let text = words.to_string();
            quick = quick.child(el().key(format!("room-quick-{i}")).h(34.0).px(9.0).radius(17.0).center().fill(white(0.08))
                .hover_fill(white(0.16)).border(1.0, white(0.12)).cursor(Cursor::Pointer).focusable(true).press_on_return().tv()
                .focus_fill(white(0.20)).label(*words).help(*words).on_press(move |s: &mut State| rooms::send_chat(s, &text))
                .child(label(*words, 12.0, 500.0, Color::WHITE)));
        }
        c0 = c0.child(quick);
        c0 = c0.child(label("Type on a phone in the room", 11.0, 400.0, white(0.48)).truncate());
    }
    c0
}

fn bottom_chat(snap: &Snapshot, w: f32, h: f32, safe: [f32; 4]) -> El {
    let mut c0 = col().key("room-over").w((w - 24.0).max(200.0)).max_h((h * 0.42).max(110.0)).gap(6.0).px(12.0).py(8.0)
        .radius(16.0).fill(black(0.58)).border(1.0, white(0.16));
    c0 = c0.child(row().w_full().center().child(el().w(36.0).h(4.0).radius(2.0).fill(white(0.40))));
    if let Some(v) = &snap.view {
        c0 = c0.child(row().w_full().items_center().gap(6.0)
            .child(icon(&icons::DEVICES, 14.0).color(Color::WHITE))
            .child(label(rooms::actor_line(v), 12.0, 500.0, white(0.84)).truncate().grow(1.0).shrink().key("room-over-actor")));
    }
    let mut reactions = row().w_full().gap(5.0).items_center().flex_wrap();
    for what in rooms::REACTIONS {
        let w2 = what.to_string();
        let words = rooms::react_words(what);
        reactions = reactions.child(el().key(format!("room-react-{what}")).h(34.0).px(10.0).radius(17.0).center()
            .fill(white(0.10)).hover_fill(white(0.18)).border(1.0, white(0.14)).cursor(Cursor::Pointer)
            .focusable(true).press_on_return().tv().focus_fill(white(0.22)).label(words).help(words)
            .on_press(move |s: &mut State| rooms::react(s, &w2))
            .child(label(words, 12.0, 600.0, Color::WHITE)));
    }
    c0 = c0.child(reactions);
    if let Some(l) = snap.chat.last() {
        let name = if l.name.is_empty() { "Someone" } else { l.name.as_str() };
        c0 = c0.child(label(format!("{name}: {}", l.text), 12.0, 400.0, white(0.86)).truncate().w_full().key("room-over-last"));
    }
    let _ = safe;
    c0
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
        if let Some(layer) = room_layer(s, w, h) { return base.child(layer); }
        base.children(player_chrome(s, w, h, [0.0; 4], false, false))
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

    /// Every state of the room draws its words on every layout: no room, join, waiting, connecting, reconnecting,
    /// in room as host and guest, host-only lock, sharing confirmation, shared live, ended, refused and failed.
    #[test]
    fn every_room_state_is_drawn_on_every_layout() {
        let mut rt = runtime(|s| shown(s, room_snapshot("guest", "waiting", false, false, false)));
        assert!(has(&rt, "room-panel") && says(&rt, "Waiting for the host to let you in."));
        rt.update(|s, _| shown(s, room_snapshot("guest", "connecting", false, false, false)));
        settle(&mut rt);
        assert!(says(&rt, "Joining the room"));
        rt.update(|s, _| shown(s, room_snapshot("guest", "reconnecting", false, false, false)));
        settle(&mut rt);
        assert!(has(&rt, "room-state"));
        rt.update(|s, _| shown(s, room_snapshot("host", "joined", false, false, false)));
        settle(&mut rt);
        for k in ["room-code", "room-copy", "room-actor", "room-members", "room-member-h", "room-member-g", "room-member-b",
            "room-host-only", "room-share", "room-chat-list", "room-react-heart", "room-leave"] {
            assert!(has(&rt, k), "host room has {k}");
        }
        assert!(says(&rt, "Ada paused at 12:04") && says(&rt, "Reconnecting") && says(&rt, "No copy"));
        rt.update(|s, _| shown(s, room_snapshot("guest", "joined", true, true, false)));
        settle(&mut rt);
        assert!(says(&rt, "Only Sam can control") && !has(&rt, "room-host-only"), "guest cannot toggle host controls");
        assert!(!says(&rt, "can't play it"), "the guest is no longer told the host's stream cannot play");
        rt.update(|s, _| shown(s, room_snapshot("host", "joined", false, false, true)));
        settle(&mut rt);
        assert!(has(&rt, "room-live") && says(&rt, "Shared live"));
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
                shown(s, snap);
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
            rooms::reset(); rooms::open(s); rooms::adopt(s, room_snapshot("host", "joined", false, false, false));
        });
        assert!(has(&rt, "room-share") && says(&rt, "Off"));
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
        assert!(says(&rt, "Not in your sources. Stay in the room?"), "the guest is told");
        assert_eq!(rooms::stage(&rt.state), Stage::InRoom, "and may stay in the room");
    }

    /// Every control in a room can be focused like a remote moves focus and pressed with OK; the host-only control is
    /// only offered to the host, sharing is shown unavailable and asks nothing, and a phone types while a TV picks
    /// short messages.
    #[test]
    fn every_control_is_reached_and_pressed_like_a_remote() {
        let mut rt = runtime(|s| shown(s, room_snapshot("host", "joined", false, false, false)));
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
            rt.update(|s, _| s.approve_code_edit = rune::TextEdit::new("Hello all"));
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
        assert!(has(&rt, "room-panel"));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert!(rooms::sent_log().is_empty(), "open start sheet");
        press_key(&mut rt, "room-join-open");
        settle(&mut rt);
        assert!(rooms::sent_log().is_empty(), "open join form");
        rt.update(|s, _| s.pair_code_edit = rune::TextEdit::new("ABCD2345"));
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
        assert_eq!(rt.state.pair_code_edit.text, "abcd234");
        rooms::clear_sent();
        rt.update(|s, tx| rooms::join_room(s, tx));
        let log = rooms::sent_log();
        assert_eq!(log.first().map(|x| x.0.as_str()), Some("/api/room/join"));
        assert!(log.first().is_some_and(|x| x.1.contains("ABCD234")));
    }

    /// The player's room layer puts chat and reactions beside the picture on TV and a computer, over it on a
    /// phone, and carries the pause toast and version nudge without covering the controls.
    #[test]
    fn the_player_keeps_chat_and_reactions_by_the_picture() {
        let mut rt = runtime(|s| {
            rooms::reset();
            let mut snap = room_snapshot("guest", "joined", false, false, false);
            snap.reaction = Some(Reaction { from: "h".into(), name: "Sam".into(), what: "heart".into(), at: 1 });
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
            rooms::adopt(s, snap);
        });
        assert!(has(&rt, "player-room-layer") && !has(&rt, "player-room"), "no floating Watch together pill in the room layer");
        let keys = if on_tv() || !phone_layout() { ["room-side", "room-react-heart"] } else { ["room-over", "room-react-heart"] };
        for k in keys { assert!(has(&rt, k), "{k} is beside the picture"); }
        assert!(says(&rt, "Ready?"));
        // The toast appears after a newer room state names who paused.
        rt.update(|s, _| {
            let old = rooms::snapshot(s);
            let mut next = old.clone();
            if let Some(v) = next.view.as_mut() { v.playback.seq += 1; v.playback.what = "paused".into(); v.playback.by = "h".into(); v.playback.at_ms = 724_000; }
            rooms::adopt(s, next);
        });
        settle(&mut rt);
        assert!(has(&rt, "room-toast") && says(&rt, "Sam paused"));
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
        assert!(rooms::is_open(&rt.state) && has(&rt, "room-panel"), "the pill opened the room sheet");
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
        assert!(rooms::is_open(&rt.state) && rooms::join_form(&rt.state), "the link opened the join form");
        assert_eq!(rt.state.pair_code_edit.text, "ABCD23");
        assert!(has(&rt, "room-panel") && has(&rt, "room-code-input"));
        assert!(rooms::sent_log().is_empty(), "the link alone asks core nothing");
    }

    /// The room's own button in the player opens its panel, which draws over the picture on every layout.
    #[test]
    fn the_room_panel_draws_over_the_player_on_every_layout() {
        rooms::clear_sent();
        let mut rt = full_runtime(|s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            rooms::open(s);
            let _ = rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
        }, false);
        assert!(has(&rt, "player"), "the player is drawn");
        assert!(rooms::is_open(&rt.state) && has(&rt, "room-panel"), "the open panel is drawn over the player");
        assert!(has(&rt, "player"), "the picture stays under the panel");
        assert!(!has(&rt, "player-room-layer"), "the open sheet needs no empty layer behind the player's controls");
        // Closed while still in the room, the active room's layer and its room button return and open the sheet.
        rt.update(|s, _| rooms::close(s));
        settle(&mut rt);
        assert!(!has(&rt, "room-panel"));
        assert!(has(&rt, "player-room-layer") && (has(&rt, "player-room") || has(&rt, "player-more")), "the room button is among the player's controls");
        let (key, _) = room_button(&mut rt);
        press_key(&mut rt, &key);
        assert!(has(&rt, "room-panel") && has(&rt, "player"), "the button opens the panel over the picture");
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
        assert!(!has(&rt, "room-panel") && !rooms::is_open(&rt.state), "the first Back closes the panel");
        assert!(has(&rt, "player"), "the player stays up");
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
        assert!(has(&rt, "room-panel"));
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
        assert!(has(&rt, "player") && (has(&rt, "room-side") || has(&rt, "room-over")), "the player is drawn with the room's chat");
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
        }, false);
        assert!(has(&rt, "player") && has(&rt, "room-reaction-bubble"), "the active reaction shows over the picture");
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

    /// Hidden controls build no Watch together button; showing them builds it again, directly or in More.
    #[test]
    fn a_hidden_players_controls_build_no_room_button() {
        let mut rt = full_runtime_at(layout_size(), |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
        }, false);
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
        assert!(!has(&rt, "player-room-layer"), "no empty room layer is mounted");
        rt.update(|s, _| { if let Some(p) = &mut s.play { p.tv_controls_hidden = false; p.controls_pinned = true; } });
        for _ in 0..3 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert_eq!(take_room_layers(), 0, "the shown player built its empty room layer every frame");
        assert!(!has(&rt, "player-room-layer"), "no empty room layer is mounted with nothing in it");
        if has(&rt, "player-room") { assert!(has(&rt, "player-room")); }
        else {
            assert!(has(&rt, "player-more"), "a full row carries Watch together behind More");
            press_key(&mut rt, "player-more");
            assert!(has(&rt, "more-room"));
        }
        rt.update(|s, _| { let _ = rooms::adopt(s, room_snapshot("guest", "joined", false, false, false)); });
        for _ in 0..4 { rt.update(|_, tx| tx.instant()); rt.frame(1.0 / 60.0); }
        assert!(take_room_layers() > 0, "a room brings the overlay layer back");
        assert!(has(&rt, "player-room-layer") && (has(&rt, "room-side") || has(&rt, "room-over")));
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
        for key in ["player-room-layer", "room-layer", "rec-clash", "mv-chooser", "live-banner", "taken-scrim"] {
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
        rt.update(|s, _| rooms::open(s));
        settle(&mut rt);
        assert!(has(&rt, "room-layer"), "an open room sheet is drawn on Home");
        rt.update(|s, _| rooms::close(s));
        settle(&mut rt);
        assert!(!has(&rt, "room-layer"), "closing the room removes its layer");
    }

    /// The reaction bubble pins to the right only on TV and computer, and the Watch together button shows only
    /// while the player's controls are shown, so a hidden or absent player layer stays clear.
    #[test]
    fn the_players_reaction_bubble_stays_narrow_and_the_button_follows_controls() {
        let mut rt = runtime(|s| {
            rooms::reset();
            let mut snap = room_snapshot("guest", "joined", false, false, false);
            snap.reaction = Some(Reaction { from: "h".into(), name: "Sam".into(), what: "heart".into(), at: 1 });
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), ..Default::default() }, vec![]);
            rooms::adopt(s, snap);
        });
        assert!(has(&rt, "room-reaction-bubble"));
        assert!(!has(&rt, "player-room"), "no floating Watch together pill in the room layer");
        if on_tv() || !phone_layout() {
            let w = size().0;
            let bubble = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("room-reaction-bubble")).expect("reaction bubble");
            assert!(bubble.rect[2] < w * 0.5, "the bubble has its own width at the right, not a bar across the picture: {:?}", bubble.rect);
        }
        rt.update(|s, _| { if let Some(p) = &mut s.play { p.tv_controls_hidden = true; } });
        settle(&mut rt);
        assert!(!has(&rt, "player-room"), "no room button while the controls are hidden");
        let quiet = runtime(|_| {});
        assert!(!has(&quiet, "player-room"), "no player means no Watch together button over anything");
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

    /// Watch together is one of the player's own buttons on every layout: with the controls, beside devices, lit
    /// while a room is open, and behind More when the row is full. It is never a floating pill over the title bar.
    #[test]
    fn the_watch_together_button_sits_in_the_players_controls_on_every_layout() {
        let sz = layout_size();
        let (w, h) = sz;
        let mut closed = full_runtime_at(sz, |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
        }, false);
        let (key, dark) = room_button(&mut closed);
        assert_eq!(dark.help.as_deref(), Some("Watch together"));
        assert!(inside(dark.rect, w, h), "the button stays inside the window: {:?}", dark.rect);
        assert!(dark.path.contains("player-bottom") || dark.path.contains("player-more-sheet"), "in the player's controls: {}", dark.path);
        assert!(!dark.path.contains("player-room-layer"), "not in the floating room layer: {}", dark.path);
        if dark.path.contains("player-bottom") {
            for other in ["player-back", "player-top", "seek"] {
                if let Some((r, _)) = closed.presented(other) {
                    assert!(!overlaps(dark.rect, r), "the button must not cover {other}: {:?} vs {r:?}", dark.rect);
                }
            }
        }
        press_key(&mut closed, &key);
        assert!(has(&closed, "room-panel"), "the button opens the room sheet");
        let mut lit = full_runtime_at(sz, |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            rooms::reset();
            rooms::adopt(s, room_snapshot("guest", "joined", false, false, false));
        }, false);
        let (key, bright) = room_button(&mut lit);
        assert_eq!(bright.help.as_deref(), Some("Watch together"));
        assert!(inside(bright.rect, w, h) && (bright.path.contains("player-bottom") || bright.path.contains("player-more-sheet")));
        assert!(bright.fill.a > dark.fill.a, "lit while a room is open: {:?} vs {:?}", bright.fill, dark.fill);
        press_key(&mut lit, &key);
        assert!(has(&lit, "room-panel"), "the lit button opens the room sheet");
    }

    /// Opening Watch together from More and closing the sheet with Back or its Close button brings the controls back
    /// and returns the remote to More, the control it came from.
    #[test]
    fn closing_the_room_sheet_returns_the_remote_to_more() {
        let mut rt = full_runtime_at((412.0, 900.0), |s| {
            let item = crate::Playing { title: "Dune".into(), media_key: "ep|p|1".into(), tmdb: Some(1), show: true, ..Default::default() };
            let next = crate::Playing { title: "Next".into(), media_key: "ep|p|2".into(), ..Default::default() };
            s.play(item, vec![next]);
        }, false);
        assert!(!has(&rt, "player-room") && has(&rt, "player-more"), "a full row carries Watch together behind More");
        for (how, key) in [("Back", None), ("Close", Some("room-close"))] {
            press_key(&mut rt, "player-more");
            press_key(&mut rt, "more-room");
            assert!(has(&rt, "room-panel"), "{how}: the More row opened the room sheet");
            rt.update(|s, _| if let Some(p) = &mut s.play { p.tv_controls_hidden = true; p.shown_until = 0.0; p.controls_pinned = false; });
            settle(&mut rt);
            assert!(!has(&rt, "player-more"), "{how}: the controls hid under the sheet");
            if let Some(key) = key { press_key(&mut rt, key); } else { press_back(&mut rt); }
            assert!(!has(&rt, "room-panel"), "{how}: the sheet closed");
            assert_eq!(rt.core().focused_key().as_deref(), Some("player-more"), "{how}: focus returns to More and the controls are back");
        }
    }

    /// The devices sheet carries Watch together as one ordinary row on every layout; pressing it opens the room panel
    /// over the sheet, asking core nothing, and closing the room returns focus to the row.
    #[cfg(linked)]
    #[test]
    fn the_devices_sheet_row_opens_watch_together_on_every_layout() {
        rooms::clear_sent();
        let sz = layout_size();
        let words = crate::t!("Watch together");
        let mut rt = full_runtime_at(sz, |s| {
            s.play(crate::Playing { title: "Dune: Part Two".into(), media_key: "movie|1|1".into(), tmdb: Some(1), ..Default::default() }, vec![]);
            s.devices.open = true;
        }, false);
        assert!(has(&rt, "devices-room") && says(&rt, words), "the devices sheet carries the row");
        let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("devices-room")).expect("the Watch together row");
        assert_eq!(row.help.as_deref(), Some(words));
        assert!(inside(row.rect, sz.0, sz.1), "the row stays inside the window: {:?}", row.rect);
        press_key(&mut rt, "devices-room");
        assert!(rooms::is_open(&rt.state) && has(&rt, "room-panel"), "the row opens the room panel");
        assert!(rt.state.devices.open, "the devices sheet stays under the room so its row can take focus back");
        assert!(rooms::sent_log().is_empty(), "opening the room asks core nothing");
        press_back(&mut rt);
        assert!(!rooms::is_open(&rt.state) && !has(&rt, "room-panel"), "Back closes the room sheet");
        assert_eq!(rt.core().focused_key().as_deref(), Some("devices-room"), "focus returns to the Watch together row");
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
        let mut rt = runtime(|s| shown(s, room_snapshot("host", "joined", false, false, false)));
        assert!(!says(&rt, "Copied"));
        press_key(&mut rt, "room-copy");
        assert!(rt.take_copy_request().is_some_and(|c| c.content().text().contains("ABCD2345")));
        assert!(says(&rt, "Copied") && std::ptr::eq(copy_glyph(rooms::copied(&rt.state)), &icons::CHECK));
        // The failed state's Try again button uses the Retry glyph, not a remote.
        let failed = runtime(|s| shown(s, room_snapshot("guest", "failed", false, false, false)));
        assert!(has(&failed, "room-retry") && says(&failed, "Couldn't reach the host."));
    }

}
