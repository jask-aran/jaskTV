//! Watch together: the room this app is in, as core's `/api/room` tells it (rust/core/src/rooms/net.rs), and the
//! small state the screen keeps between redraws. Core owns the connection, the room order and the clock; this file
//! only asks it to start, join, play, pause, jump, chat and leave, and follows what it says the room is doing.
//! Nothing here asks core anything until someone presses a room control or a room is already open.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use rune::{TextEdit, Tx};

use crate::{Playing, State};

/// The figure the host is shown before sending their own stream. Core has no upload probe yet, so this is a stated
/// estimate, not a measurement; `fits` below uses it and the confirmation says so.
pub(crate) const SHARE_UP_BPS: u64 = 6_000_000;
/// What one guest's copy may need: enough for a 1080p stream.
pub(crate) const SHARE_WANT_BPS: u64 = 4_000_000;
/// A guest only follows a different position once it is more than this far out, as core's Follower does.
const JUMP_MS: i64 = 1_500;
/// A runtime difference above this makes a copy another version, with the room position nudged to match.
const VERSION_MS: i64 = 2_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub open: bool,
    pub ended: bool,
    pub role: String,
    pub you: String,
    pub code: String,
    pub state: String,
    pub view: Option<View>,
    pub knocks: Vec<Knock>,
    pub chat: Vec<Line>,
    pub reaction: Option<Reaction>,
    pub sync: Option<Sync>,
    pub refusal: Option<String>,
    pub error: Option<String>,
    pub rev: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct View {
    pub id: String,
    pub title: String,
    pub code: String,
    pub members: Vec<Member>,
    pub playback: Playback,
    pub host_only: bool,
    pub sharing: Sharing,
    pub seq: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Member {
    pub id: String,
    pub name: String,
    pub host: bool,
    pub here: bool,
    pub has: String,
    pub device: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Playback {
    pub media: Option<Media>,
    pub playing: bool,
    pub at_ms: i64,
    pub host_ms: i64,
    pub seq: u64,
    pub by: String,
    pub what: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Media {
    pub kind: String,
    pub ids: Vec<(String, String)>,
    pub title: String,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub runtime_ms: i64,
    pub channel: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Sharing {
    pub on: bool,
    pub up_bps: u64,
    pub fits: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Line {
    pub from: String,
    pub name: String,
    pub text: String,
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Reaction {
    pub from: String,
    pub name: String,
    pub what: String,
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Knock {
    pub ask: String,
    pub from: Person,
    pub device: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Person {
    pub user: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Sync {
    pub playing: bool,
    pub at_ms: i64,
}

/// Where this device's copy stands against what the room is watching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Own {
    Own,
    OtherVersion(String),
    Missing,
    HostStream,
    Looking,
}

/// The screen's own memory: what core last said and what the person has open or half typed.
#[derive(Default)]
pub(crate) struct Ui {
    pub snapshot: Snapshot,
    /// The Watch together sheet or panel is shown.
    pub open: bool,
    /// The join-by-code form is the front of the sheet.
    pub join_form: bool,
    /// JASKTV_START made this up: draw it, ask core nothing and send nothing.
    pub made_up: bool,
    pub notice: Option<String>,
    pub copied_at: Option<f64>,
    /// Whether the host is deciding about sending their stream; the warning shows first.
    pub confirm_share: bool,
    pub last_poll_at: f64,
    pub next_poll: f64,
    pub polling: bool,
    pub poll_gen: u64,
    pub snap_at: f64,
    pub toast: Option<(String, f64)>,
    pub reaction_at: Option<f64>,
    pub reaction: Option<Reaction>,
    /// The last `has` sent for the current title, so the room is told once.
    pub told_has: Option<String>,
    pub tick: f64,
    /// Pairing's code field is borrowed while the room sheet is open; the old value is put back on close.
    pub saved_pair: Option<TextEdit>,
    pub saved_chat: Option<TextEdit>,
    /// Made-up sample only: what the guest's copy is, since no player is open in the still.
    pub sample_own: Option<Own>,
}

thread_local! {
    static ROOM: RefCell<Ui> = RefCell::new(Ui::default());
}

fn ui<R>(f: impl FnOnce(&mut Ui) -> R) -> R {
    ROOM.with(|r| f(&mut r.borrow_mut()))
}

#[cfg(test)]
thread_local! {
    static SENT: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn sent_log() -> Vec<(String, String)> { SENT.with(|q| q.borrow().clone()) }

#[cfg(test)]
pub(crate) fn clear_sent() { SENT.with(|q| q.borrow_mut().clear()); }

fn post(s: &State, path: &'static str, body: Value, apply: impl FnOnce(&mut State, Result<Value, String>) + Send + 'static) {
    let text = body.to_string();
    #[cfg(test)]
    {
        let _ = (s, apply);
        SENT.with(|q| q.borrow_mut().push((path.to_string(), text)));
    }
    #[cfg(not(test))]
    {
        let _ = &text;
        crate::net::post_then(&s.handle, path, text, move |s, r, _| apply(s, r));
    }
}

fn get(s: &State, path: String, apply: impl FnOnce(&mut State, Result<Snapshot, String>) + Send + 'static) {
    #[cfg(test)]
    {
        let _ = (s, apply);
        SENT.with(|q| q.borrow_mut().push((path, String::new())));
    }
    #[cfg(not(test))]
    {
        let _ = &path;
        crate::net::get(&s.handle, &path, move |s, r: Result<Snapshot, String>, _| apply(s, r));
    }
}

/// Forgets everything kept for a room. Used when the app launches afresh and by tests.
pub(crate) fn reset() {
    ui(|u| *u = Ui::default());
}

/// Drops any room answer still on its way: after leaving, or when a newer ask has taken over.
fn invalidate_poll() {
    ui(|u| { u.poll_gen = u.poll_gen.wrapping_add(1); u.polling = false; });
}

pub(crate) fn is_open(s: &State) -> bool { ui(|u| u.open) }

pub(crate) fn snapshot(s: &State) -> Snapshot { ui(|u| u.snapshot.clone()) }

pub(crate) fn made_up(s: &State) -> bool { ui(|u| u.made_up) }

pub(crate) fn notice(s: &State) -> Option<String> { ui(|u| u.notice.clone()) }

pub(crate) fn confirm_share(s: &State) -> bool { ui(|u| u.confirm_share) }

pub(crate) fn join_form(s: &State) -> bool { ui(|u| u.join_form) }

pub(crate) fn copied(s: &State) -> bool {
    let now = s.clock;
    ui(|u| u.copied_at.is_some_and(|at| now - at < 2.0))
}

pub(crate) fn toast(s: &State) -> Option<String> {
    let now = s.clock;
    ui(|u| u.toast.as_ref().filter(|(_, until)| *until > now).map(|(text, _)| text.clone()))
}

pub(crate) fn reaction(s: &State) -> Option<Reaction> {
    let now = s.clock;
    ui(|u| u.reaction.clone().filter(|_| u.reaction_at.is_some_and(|at| now - at < 4.0)))
}

/// What stage the screen is in, from the join form and core's last snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage { Off, Join, Starting, Waiting, Connecting, Reconnecting, InRoom, Refused, Ended, Failed }

pub(crate) fn stage(s: &State) -> Stage {
    let snap = snapshot(s);
    if ui(|u| u.made_up) {
        if snap.state == "ended" { return Stage::Ended; }
        if snap.open && snap.role == "guest" && snap.state == "waiting" { return Stage::Waiting; }
        if snap.open && snap.role == "guest" && snap.state == "connecting" { return Stage::Connecting; }
        if snap.open && snap.role == "guest" && snap.state == "reconnecting" { return Stage::Reconnecting; }
        if snap.open && snap.view.is_some() { return Stage::InRoom; }
        if join_form(s) { return Stage::Join; }
        return Stage::Off;
    }
    match snap.state.as_str() {
        "waiting" => Stage::Waiting,
        "connecting" => Stage::Connecting,
        "reconnecting" => Stage::Reconnecting,
        "refused" => Stage::Refused,
        "failed" => Stage::Failed,
        "ended" => Stage::Ended,
        _ if snap.open && snap.view.is_some() => Stage::InRoom,
        _ if snap.ended => Stage::Ended,
        _ => if join_form(s) { Stage::Join } else { Stage::Off },
    }
}

/// Opening the panel keeps what was in the pairing fields and gives the sheet its own empty ones.
pub(crate) fn open(s: &mut State) {
    ui(|u| {
        if u.open { return; }
        u.open = true;
        u.notice = None;
        u.confirm_share = false;
        u.join_form = false;
        u.saved_pair = Some(s.pair_code_edit.clone());
        u.saved_chat = Some(s.approve_code_edit.clone());
        s.pair_code_edit = TextEdit::new("");
        s.approve_code_edit = TextEdit::new("");
    });
}

fn close_panel(s: &mut State) {
    ui(|u| {
        u.open = false;
        u.join_form = false;
        u.confirm_share = false;
        u.notice = None;
        if let Some(old) = u.saved_pair.take() { s.pair_code_edit = old; }
        if let Some(old) = u.saved_chat.take() { s.approve_code_edit = old; }
    });
}

/// Closing the sheet alone. The room, if any, stays open and keeps following core.
pub(crate) fn close(s: &mut State) { close_panel(s); }

pub(crate) fn back(s: &mut State, tx: &mut Tx) -> bool {
    let (open, join, in_room) = ui(|u| (u.open, u.join_form, u.snapshot.open || u.made_up && u.snapshot.view.is_some()));
    if open {
        if join && !in_room {
            ui(|u| { u.join_form = false; u.notice = None; });
            if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-join-open", true); }
        } else {
            close_panel(s);
            if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown(if s.play.is_some() { "player-room" } else { "watch-together" }, true); }
        }
        return true;
    }
    let active = ui(|u| (u.snapshot.open || u.made_up && u.snapshot.view.is_some()) && !u.made_up && u.snapshot.state != "ended");
    if active {
        leave_room(s, tx);
        return true;
    }
    false
}

/// The room's own key handling: Back closes the sheet, then leaves the room. Other keys go on to the screen.
pub(crate) fn key(s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        rune::Key::Escape => back(s, tx),
        _ => false,
    }
}

pub(crate) fn join_code_clean(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_whitespace() && *c != '-').filter(|c| c.is_ascii_alphanumeric()).take(16).collect::<String>().to_ascii_uppercase()
}

pub(crate) fn share_fits(up_bps: u64, want_bps: u64) -> bool { up_bps >= want_bps }

pub(crate) fn share_words() -> String {
    format!("About {} Mbit/s: one guest at {} Mbit/s; two may stutter.",
        SHARE_UP_BPS / 1_000_000, SHARE_WANT_BPS / 1_000_000)
}

pub(crate) fn invite_text(code: &str) -> String {
    format!("Join me on zedTV Watch together with code {code}")
}

fn fault(s: &mut State, words: impl Into<String>) { ui(|u| u.notice = Some(words.into())); }

fn snapshot_of(v: &Value) -> Option<Snapshot> {
    if v.get("open").is_none() && v.get("rev").is_none() && v.get("state").is_none() { return None; }
    serde_json::from_value(v.clone()).ok()
}

/// Takes core's answer to any room call. A snapshot replaces what is shown; `{ok:true}` finishes leaving.
pub(crate) fn apply_reply(s: &mut State, r: Result<Value, String>) {
    match r {
        Ok(v) => {
            if let Some(e) = v["error"].as_str() { fault(s, e); return; }
            if let Some(snap) = snapshot_of(&v) {
                ui(|u| { u.notice = None; });
                adopt(s, snap);
                return;
            }
            if v["ok"].as_bool() == Some(true) {
                invalidate_poll();
                ui(|u| {
                    u.snapshot = Snapshot::default();
                    u.notice = None;
                    u.told_has = None;
                    u.toast = None;
                    u.reaction = None;
                    u.reaction_at = None;
                    u.made_up = false;
                });
                close_panel(s);
            }
        }
        Err(_) => fault(s, "Can't reach the room service."),
    }
}

/// Adopts one snapshot from core, setting the short-lived pause/seek toast and reaction when they changed.
pub(crate) fn adopt(s: &mut State, snap: Snapshot) -> bool {
    let now = s.clock;
    let changed = ui(|u| {
        if u.snapshot.open && u.snapshot.code == snap.code && u.snapshot.rev > snap.rev { return false; }
        let old = std::mem::replace(&mut u.snapshot, snap.clone());
        u.polling = false;
        u.snap_at = now;
        let old_seq = old.view.as_ref().map_or(0, |v| v.playback.seq);
        let new_seq = snap.view.as_ref().map_or(0, |v| v.playback.seq);
        if old_seq > 0 && new_seq > old_seq {
            if let Some(v) = &snap.view {
                let p = &v.playback;
                if !p.by.is_empty() {
                    let name = name_of(&v.members, &p.by);
                    let verb = match p.what.as_str() {
                        "paused" => "paused".to_string(),
                        "played" => "played".to_string(),
                        "jumped" => format!("jumped to {}", clock_text(p.at_ms)),
                        "started" => "started".to_string(),
                        "changed" => "changed the title".to_string(),
                        _ => "moved".to_string(),
                    };
                    u.toast = Some((format!("{name} {verb}"), now + 4.0));
                }
            }
        }
        if snap.reaction.is_some() && snap.reaction != old.reaction {
            u.reaction = snap.reaction.clone();
            u.reaction_at = Some(now);
        } else if snap.reaction.is_none() {
            u.reaction = None;
            u.reaction_at = None;
        }
        if snap.state == "ended" || snap.ended {
            u.confirm_share = false;
            u.toast = None;
            u.reaction = None;
            u.reaction_at = None;
            u.told_has = None;
        }
        if snap.state != old.state || snap.code != old.code { u.told_has = None; }
        old != snap
    });
    changed
}

pub(crate) fn name_of(members: &[Member], id: &str) -> String {
    members.iter().find(|m| m.id == id).map(|m| m.name.clone()).unwrap_or_else(|| "Someone".into())
}

pub(crate) fn host_name(v: &View) -> String {
    v.members.iter().find(|m| m.host).map(|m| m.name.clone()).unwrap_or_else(|| "the host".into())
}

pub(crate) fn may_control(snap: &Snapshot) -> bool {
    let Some(v) = &snap.view else { return false };
    snap.role == "host" || !v.host_only
}

pub(crate) fn clock_text(ms: i64) -> String {
    let secs = (ms.max(0) / 1000) as u64;
    let (h, m, sec) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") }
}

pub(crate) fn actor_line(v: &View) -> String {
    let p = &v.playback;
    if p.media.is_none() || p.by.is_empty() { return "Nothing playing yet.".into(); }
    let name = name_of(&v.members, &p.by);
    match p.what.as_str() {
        "paused" => format!("{name} paused at {}", clock_text(p.at_ms)),
        "played" => format!("{name} played at {}", clock_text(p.at_ms)),
        "jumped" => format!("{name} jumped to {}", clock_text(p.at_ms)),
        "started" => format!("{name} started {}", v.title),
        "changed" => format!("{name} changed the title"),
        _ => format!("{name} is in charge at {}", clock_text(p.at_ms)),
    }
}

/// Turns the app's playing item into the small description core shares. No URL or path crosses here.
pub(crate) fn media_of(item: &Playing, duration: f64) -> Media {
    let live = item.media_key.starts_with("live|") || item.media_key.starts_with("live:");
    let kind = if live { "live" } else if item.show { "episode" } else { "movie" };
    let mut ids = Vec::new();
    if let Some(tmdb) = item.tmdb {
        ids.push(("tmdb".into(), tmdb.to_string()));
    } else if !item.media_key.is_empty() {
        ids.push(("key".into(), item.media_key.clone()));
    }
    Media {
        kind: kind.into(),
        ids,
        title: item.title.clone(),
        year: None,
        season: item.season.map(|v| v as i32),
        episode: item.episode.map(|v| v as i32),
        runtime_ms: if live { 0 } else { (duration.max(0.0) * 1000.0) as i64 },
        channel: live.then(|| item.media_key.clone()),
    }
}

fn same_ids(a: &Media, b: &Media) -> bool {
    a.ids.iter().any(|(k, v)| b.ids.iter().any(|(k2, v2)| k == k2 && v == v2 && !v.is_empty()))
}

pub(crate) fn version_nudge(own_runtime_ms: i64, room_runtime_ms: i64) -> Option<String> {
    if own_runtime_ms <= 0 || room_runtime_ms <= 0 { return None; }
    let diff = room_runtime_ms.saturating_sub(own_runtime_ms);
    if diff.abs() <= VERSION_MS { return None; }
    let mins = (diff.abs() as f64 / 60_000.0).round().max(1.0) as i64;
    Some(if diff > 0 {
        format!("Different version: the room's is {mins} min longer. Time is nudged to match.")
    } else {
        format!("Different version: yours is {mins} min longer. Time is nudged to match.")
    })
}

/// Where `room_ms` falls in a copy of another length, so cuts stay roughly together.
pub(crate) fn sync_target_ms(room_ms: i64, room_runtime_ms: i64, own_runtime_ms: i64) -> i64 {
    if room_ms <= 0 || room_runtime_ms <= 0 || own_runtime_ms <= 0 { return room_ms.max(0); }
    if (room_runtime_ms - own_runtime_ms).abs() <= VERSION_MS { return room_ms; }
    let scaled = (i128::from(room_ms.max(0)) * i128::from(own_runtime_ms) / i128::from(room_runtime_ms))
        .clamp(0, i128::from(own_runtime_ms));
    scaled as i64
}

pub(crate) fn situation(s: &State) -> Own {
    let snap = snapshot(s);
    let Some(v) = &snap.view else { return Own::Looking; };
    let Some(room) = &v.playback.media else { return Own::Looking; };
    if let Some(sample) = ui(|u| u.sample_own.clone()) {
        if made_up(s) { return sample; }
    }
    if let Some(me) = v.members.iter().find(|m| m.id == snap.you && m.has == "host_stream") {
        let _ = me;
        return Own::HostStream;
    }
    let Some(play) = &s.play else {
        if made_up(s) { return Own::Missing; }
        return Own::Missing;
    };
    let own = media_of(&play.item, play.duration);
    if own.kind == room.kind && same_ids(&own, room) || own.kind == room.kind && own.title.eq_ignore_ascii_case(&room.title) {
        if let Some(words) = version_nudge(own.runtime_ms, room.runtime_ms) {
            return Own::OtherVersion(words);
        }
        return Own::Own;
    }
    if !own.title.is_empty() && own.title.eq_ignore_ascii_case(&room.title) {
        if let Some(words) = version_nudge(own.runtime_ms, room.runtime_ms) {
            return Own::OtherVersion(words);
        }
        return Own::OtherVersion("Different version. Time is nudged to match.".into());
    }
    Own::Missing
}

pub(crate) fn has_word(has: &str) -> &'static str {
    match has {
        "own" => "Has this copy",
        "other_version" => "Has another version",
        "none" => "No copy",
        "host_stream" => "Watching the host's stream",
        "looking" => "Looking for it",
        _ => "Looking for it",
    }
}

pub(crate) fn react_words(what: &str) -> &'static str {
    match what {
        "heart" => "Love",
        "laugh" => "Laugh",
        "wow" => "Wow",
        "sad" => "Sad",
        "clap" => "Clap",
        "fire" => "Fire",
        _ => "Reaction",
    }
}

pub(crate) const REACTIONS: [&str; 6] = ["heart", "laugh", "wow", "sad", "clap", "fire"];
pub(crate) const QUICK_LINES: [&str; 4] = ["Nice!", "Go!", "Wait for me", "Paused?"];

pub(crate) fn start_room(s: &mut State, tx: &mut Tx) {
    if made_up(s) {
        ui(|u| { u.notice = Some("Made-up sample: nothing was sent.".into()); u.join_form = false; });
        return;
    }
    ui(|u| { u.notice = None; u.join_form = false; });
    post(s, "/api/room/open", json!({}), apply_reply);
    if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-close", true); }
}

pub(crate) fn show_join(s: &mut State, tx: &mut Tx) {
    ui(|u| { u.join_form = true; u.notice = None; });
    if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-code-input", true); }
}

pub(crate) fn show_join_off(s: &mut State, tx: &mut Tx) {
    ui(|u| { u.join_form = false; u.notice = None; });
    if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-join-open", true); }
}

/// Notes that the code was copied, so the button says Copied for two seconds.
pub(crate) fn mark_copied(s: &mut State) {
    let now = s.clock;
    ui(|u| u.copied_at = Some(now));
}

pub(crate) fn join_room(s: &mut State, tx: &mut Tx) {
    let code = join_code_clean(&s.pair_code_edit.text);
    if code.len() < 6 {
        fault(s, "Enter the room code.");
        return;
    }
    if made_up(s) {
        ui(|u| { u.notice = Some("Made-up sample: nothing was sent.".into()); });
        return;
    }
    ui(|u| u.notice = None);
    post(s, "/api/room/join", json!({ "code": code }), apply_reply);
    if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-close", true); }
}

pub(crate) fn answer_knock(s: &mut State, ask: &str, allow: bool, tx: &mut Tx) {
    if ui(|u| u.made_up) { return; }
    let body = json!({ "ask": ask, "allow": allow });
    post(s, "/api/room/answer", body, apply_reply);
    if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-close", true); }
}

pub(crate) fn leave_room(s: &mut State, tx: &mut Tx) {
    if ui(|u| u.made_up) {
        reset();
        close_panel(s);
        return;
    }
    let ended = snapshot(s).ended;
    ui(|u| u.notice = None);
    if ended {
        invalidate_poll();
        ui(|u| u.snapshot = Snapshot::default());
        close_panel(s);
        return;
    }
    invalidate_poll();
    post(s, "/api/room/leave", json!({}), apply_reply);
    close_panel(s);
    if let Some(p) = &mut s.play { p.tv_controls_hidden = false; }
    if crate::ui::on_tv() || tx.focus_visible() {
        tx.focus_when_shown(if s.play.is_some() { "player-room" } else { "watch-together" }, true);
    }
}

fn control(s: &mut State, path: &'static str, body: Value) {
    if !may_control(&snapshot(s)) {
        let name = snapshot(s).view.as_ref().map(host_name).unwrap_or_else(|| "the host".into());
        fault(s, format!("Only {name} can control"));
        return;
    }
    if ui(|u| u.made_up) { return; }
    post(s, path, body, apply_reply);
}

pub(crate) fn toggle_play(s: &mut State, on: bool, tx: &mut Tx) {
    if !may_control(&snapshot(s)) {
        let name = snapshot(s).view.as_ref().map(host_name).unwrap_or_else(|| "the host".into());
        fault(s, format!("Only {name} can control"));
        return;
    }
    if ui(|u| u.made_up) { ui(|u| { u.notice = None; }); return; }
    post(s, "/api/room/play", json!({ "playing": on }), apply_reply);
    let _ = tx;
}

pub(crate) fn jump_to(s: &mut State, at_ms: i64, tx: &mut Tx) {
    let _ = tx;
    control(s, "/api/room/jump", json!({ "atMs": at_ms.max(0) }));
}

pub(crate) fn set_host_only(s: &mut State, on: bool) {
    if snapshot(s).role != "host" { return; }
    if ui(|u| u.made_up) { ui(|u| { if let Some(v) = u.snapshot.view.as_mut() { v.host_only = on; } }); return; }
    post(s, "/api/room/host-only", json!({ "on": on }), apply_reply);
}

pub(crate) fn ask_share(s: &State) { ui(|u| u.confirm_share = true); }
pub(crate) fn cancel_share(s: &State) { ui(|u| u.confirm_share = false); }

pub(crate) fn set_sharing(s: &mut State, on: bool) {
    if snapshot(s).role != "host" { return; }
    ui(|u| u.confirm_share = false);
    if ui(|u| u.made_up) {
        ui(|u| { if let Some(v) = u.snapshot.view.as_mut() { v.sharing = Sharing { on, up_bps: SHARE_UP_BPS, fits: share_fits(SHARE_UP_BPS, SHARE_WANT_BPS) }; } });
        return;
    }
    let body = json!({ "on": on, "upBps": SHARE_UP_BPS, "fits": share_fits(SHARE_UP_BPS, SHARE_WANT_BPS) });
    post(s, "/api/room/share", body, apply_reply);
}

pub(crate) fn send_chat(s: &mut State, text: &str) {
    let text = text.chars().take(500).collect::<String>();
    if text.trim().is_empty() { return; }
    if ui(|u| u.made_up) {
        let me = ui(|u| u.snapshot.you.clone());
        let name = snapshot(s).view.as_ref().and_then(|v| v.members.iter().find(|m| m.id == me).map(|m| m.name.clone())).unwrap_or_else(|| "You".into());
        let at = s.clock as i64;
        ui(|u| {
            if u.snapshot.chat.len() >= 100 { u.snapshot.chat.remove(0); }
            u.snapshot.chat.push(Line { from: me, name, text: text.trim().to_string(), at });
        });
        return;
    }
    post(s, "/api/room/chat", json!({ "text": text.trim() }), apply_reply);
}

pub(crate) fn send_chat_field(s: &mut State) {
    let text = s.approve_code_edit.text.clone();
    if text.trim().is_empty() { return; }
    if !ui(|u| u.made_up) { s.approve_code_edit = TextEdit::new(""); }
    send_chat(s, &text);
}

pub(crate) fn react(s: &mut State, what: &str) {
    if !REACTIONS.contains(&what) { return; }
    if ui(|u| u.made_up) {
        let me = ui(|u| u.snapshot.you.clone());
        let name = snapshot(s).view.as_ref().and_then(|v| v.members.iter().find(|m| m.id == me).map(|m| m.name.clone())).unwrap_or_else(|| "You".into());
        ui(|u| {
            u.snapshot.reaction = Some(Reaction { from: me, name, what: what.into(), at: s.clock as i64 });
            u.reaction = u.snapshot.reaction.clone();
            u.reaction_at = Some(s.clock);
        });
        return;
    }
    post(s, "/api/room/react", json!({ "what": what }), apply_reply);
}

/// The host sends what the room is watching live (a game or channel), so every guest switches to their own copy.
pub(crate) fn share_live(s: &mut State, tx: &mut Tx) {
    if snapshot(s).role != "host" { return; }
    let Some(play) = &s.play else { fault(s, "Nothing is playing."); return; };
    let media = media_of(&play.item, play.duration);
    if media.kind != "live" { fault(s, "Play a live channel or game first."); return; }
    if ui(|u| u.made_up) {
        ui(|u| { if let Some(v) = u.snapshot.view.as_mut() { v.playback.media = Some(media.clone()); v.title = media.title.clone(); } });
        return;
    }
    post(s, "/api/room/jump", json!({ "atMs": 0, "media": media }), apply_reply);
    let _ = tx;
}

/// Follows core's Follower through the snapshot: `sync` is where the room wants this player, already measured
/// against this device's clock by core. The player is only asked to play, pause or seek; small drift is left alone.
pub(crate) fn follow_guest(s: &mut State, snap: &Snapshot) -> bool {
    if snap.role != "guest" { return false; }
    let Some(sync) = &snap.sync else { return false; };
    let Some(room) = snap.view.as_ref().and_then(|v| v.playback.media.as_ref()) else { return false; };
    let (changed, seek) = {
        let Some(p) = s.play.as_mut() else { return false; };
        if p.error.is_some() { return false; }
        let mut changed = false;
        if p.playing() != sync.playing {
            p.toggle();
            changed = true;
        }
        let own_dur = if p.duration > 0.0 { (p.duration * 1000.0) as i64 } else { 0 };
        let target = sync_target_ms(sync.at_ms, room.runtime_ms, own_dur);
        let now_ms = (p.time() * 1000.0) as i64;
        let seek = room.kind != "live" && p.opened && (now_ms - target).abs() > JUMP_MS;
        (changed, (seek, target))
    };
    if seek.0 {
        // Drop the player borrow before asking the app to move this player.
        s.seek_to(seek.1 as f64 / 1000.0);
        return true;
    }
    changed
}

/// Tells the host what this device has of the room's title, once per title. A guest without it is reported as none.
fn tell_has(s: &mut State, snap: &Snapshot) {
    if snap.role != "guest" || snap.state != "joined" || snap.view.as_ref().is_none_or(|v| v.playback.media.is_none()) { return; }
    let has = match situation(s) {
        Own::Own => "own",
        Own::OtherVersion(_) => "other_version",
        Own::Missing => "none",
        Own::HostStream => "host_stream",
        Own::Looking => "looking",
    };
    let key = snap.view.as_ref().and_then(|v| v.playback.media.as_ref()).map(|m| format!("{has}|{:?}", m.ids));
    if ui(|u| u.told_has.as_deref() == key.as_deref()) { return; }
    ui(|u| u.told_has = key);
    if made_up(s) { return; }
    post(s, "/api/room/play", json!({ "has": has }), apply_reply);
}

/// Tells the host what this player is doing when it changes: a new title, play/pause, or a seek the host's
/// timeline doesn't know about. Core ignores small repeats of the same timeline itself.
fn report_host(s: &mut State, now: f64, snap: &Snapshot) {
    if snap.role != "host" || snap.state != "joined" { return; }
    let Some(v) = &snap.view else { return; };
    let Some(p) = &s.play else { return; };
    let media = media_of(&p.item, p.duration);
    let playing = p.playing();
    let at = (p.time() * 1000.0).max(0.0) as i64;
    let old = &v.playback;
    let new_title = old.media.as_ref() != Some(&media);
    let toggled = old.media.is_some() && old.playing != playing;
    let snap_at = ui(|u| u.snap_at);
    let elapsed = ((now - snap_at).max(0.0) * 1000.0) as i64;
    let expected = if old.playing { old.at_ms.saturating_add(elapsed) } else { old.at_ms };
    let jumped = old.media.is_some() && media.kind != "live" && (at - expected).abs() > JUMP_MS;
    if !(new_title || toggled || jumped) { return; }
    if new_title || toggled {
        post(s, "/api/room/play", json!({ "media": media, "playing": playing, "atMs": at }), apply_reply);
    } else {
        post(s, "/api/room/jump", json!({ "atMs": at, "media": media }), apply_reply);
    }
}

fn expire(s: &mut State, now: f64) -> bool {
    ui(|u| {
        let before = (u.toast.clone(), u.reaction.clone(), u.copied_at);
        if u.toast.as_ref().is_some_and(|(_, until)| *until <= now) { u.toast = None; }
        if u.reaction_at.is_some_and(|at| now - at >= 4.0) { u.reaction = None; u.reaction_at = None; }
        if u.copied_at.is_some_and(|at| now - at >= 2.0) { u.copied_at = None; }
        before != (u.toast.clone(), u.reaction.clone(), u.copied_at)
    })
}

/// Called from the app's poll. Asks core for the room only while a room is open; with no room and the sheet closed
/// it does nothing at all, and the join/start sheet itself asks nothing until a button is pressed.
pub(crate) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = expire(s, now);
    let (made_up_now, open, polling, due, turn) = ui(|u| {
        let active = u.snapshot.open || (u.made_up && u.snapshot.view.is_some());
        if u.made_up || !active {
            return (u.made_up, false, false, false, 0);
        }
        let due = !u.polling && now >= u.next_poll;
        if due {
            u.polling = true;
            u.next_poll = now + 0.75;
            u.poll_gen = u.poll_gen.wrapping_add(1);
        }
        (false, u.snapshot.open, u.polling, due, u.poll_gen)
    });
    if made_up_now { return changed; }
    if open {
        let snap = snapshot(s);
        changed |= follow_guest(s, &snap);
        tell_has(s, &snap);
        report_host(s, now, &snap);
        if due {
            get(s, "/api/room".into(), move |s, r| {
                let current = ui(|u| u.poll_gen == turn);
                if current {
                    ui(|u| u.polling = false);
                    match r {
                        Ok(snap) => { adopt(s, snap); }
                        Err(_) => ui(|u| { u.notice = Some("Can't reach the room service.".into()); }),
                    }
                }
            });
        }
        if polling || due { tx.wake_after(std::time::Duration::from_millis(250)); }
    }
    changed
}

/// Sends what this device's player is doing after a person pressed play, pause or seek in the player itself, so
/// the host's timeline hears it at once instead of on the next poll.
pub(crate) fn player_action(s: &mut State, playing: bool, at_ms: i64, tx: &mut Tx) {
    let snap = snapshot(s);
    if snap.open && snap.state == "joined" {
        if snap.role == "host" {
            if let Some(v) = &snap.view {
                if let Some(media) = &v.playback.media {
                    let at = at_ms.max(0);
                    if v.playback.playing != playing {
                        post(s, "/api/room/play", json!({ "media": media, "playing": playing, "atMs": at }), apply_reply);
                    } else {
                        post(s, "/api/room/jump", json!({ "atMs": at }), apply_reply);
                    }
                }
            }
        } else if may_control(&snap) {
            if snap.view.as_ref().is_some_and(|v| v.playback.playing != playing) {
                post(s, "/api/room/play", json!({ "playing": playing }), apply_reply);
            } else {
                post(s, "/api/room/jump", json!({ "atMs": at_ms.max(0) }), apply_reply);
            }
        } else {
            let name = snap.view.as_ref().map(host_name).unwrap_or_else(|| "the host".into());
            fault(s, format!("Only {name} can control"));
        }
    }
    let _ = tx;
}

/// Made-up data for JASKTV_START=room, room:join and room:player. Nothing here asks core or opens a stream.
pub(crate) fn sample(s: &mut State, what: &str) -> bool {
    reset();
    let (host, guest, friend) = (
        Member { id: "h-sam".into(), name: "Sam".into(), host: true, here: true, has: "own".into(), device: "pc".into() },
        Member { id: "g-ada".into(), name: "Ada".into(), host: false, here: true, has: "own".into(), device: "phone".into() },
        Member { id: "g-bea".into(), name: "Bea".into(), host: false, here: false, has: "none".into(), device: "tv".into() },
    );
    let media = Media {
        kind: "movie".into(), ids: vec![("tmdb".into(), "693134".into())], title: "Dune: Part Two".into(),
        year: Some(2024), season: None, episode: None, runtime_ms: 2_660_000, channel: None,
    };
    let shared = View {
        id: "sample-room".into(), title: "Dune: Part Two".into(), code: "ABCD23".into(),
        members: vec![host.clone(), guest.clone(), friend.clone()],
        playback: Playback { media: Some(media), playing: false, at_ms: 723_000, host_ms: 0, seq: 3, by: "g-ada".into(), what: "paused".into() },
        host_only: false,
        sharing: Sharing { on: false, up_bps: SHARE_UP_BPS, fits: true },
        seq: 7,
    };
    let chat = vec![
        Line { from: "h-sam".into(), name: "Sam".into(), text: "Ready when you are.".into(), at: 1 },
        Line { from: "g-ada".into(), name: "Ada".into(), text: "Paused it — snacks.".into(), at: 2 },
    ];
    match what {
        "room:join" => {
            ui(|u| {
                u.made_up = true;
                u.open = true;
                u.join_form = true;
                u.snapshot = Snapshot::default();
            });
            s.pair_code_edit = TextEdit::new("ABCD23");
        }
        "room:player" => {
            ui(|u| {
                u.made_up = true;
                u.open = false;
                u.sample_own = Some(Own::OtherVersion("Different version: the room's is 8 min longer. Time is nudged to match.".into()));
                u.snapshot = Snapshot {
                    open: true, ended: false, role: "guest".into(), you: "g-ada".into(), code: "ABCD23".into(), state: "joined".into(),
                    view: Some(shared), knocks: vec![], chat, reaction: Some(Reaction { from: "h-sam".into(), name: "Sam".into(), what: "heart".into(), at: 3 }),
                    sync: Some(Sync { playing: false, at_ms: 723_000 }), refusal: None, error: None, rev: 9,
                };
                u.reaction = u.snapshot.reaction.clone();
                u.reaction_at = Some(s.clock);
                u.toast = Some(("Ada paused".into(), s.clock + 999.0));
            });
            if s.play.is_none() {
                s.play(Playing { media_key: "movie|sample|1".into(), title: "Dune: Part Two".into(), tmdb: Some(693134), ..Default::default() }, vec![]);
            }
        }
        "room" => {
            ui(|u| {
                u.made_up = true;
                u.open = true;
                u.snapshot = Snapshot {
                    open: true, ended: false, role: "host".into(), you: "h-sam".into(), code: "ABCD23".into(), state: "joined".into(),
                    view: Some(shared), knocks: vec![Knock { ask: "ask-1".into(), from: Person { user: "u-bea".into(), name: "Bea".into() }, device: "tv".into() }],
                    chat, reaction: None, sync: None, refusal: None, error: None, rev: 4,
                };
            });
            if s.open.is_empty() {
                let card = crate::Card { key: "movie:693134".into(), title: "Dune: Part Two".into(), tmdb: Some(693134), year: Some(2024), ..Default::default() };
                s.open.push(crate::Open { card, page: None, season: 1, downloaded_only: false, guide: vec![], late: false, sources: None, person: None });
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{App, AppSpec};

    fn state() -> State {
        reset();
        let app = App::new(AppSpec::without_init("t", (960.0, 540.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        s
    }

    fn line_view() -> View {
        View {
            members: vec![
                Member { id: "h".into(), name: "Sam".into(), host: true, ..Default::default() },
                Member { id: "g".into(), name: "Ada".into(), ..Default::default() },
            ],
            playback: Playback { media: Some(Media::default()), by: "g".into(), what: "paused".into(), at_ms: 724_000, ..Default::default() },
            ..Default::default()
        }
    }

    #[test]
    fn a_snapshot_from_core_reads_every_field_and_defaults_the_rest() {
        let v: Value = serde_json::from_str(r#"{
            "open":true,"role":"host","you":"h","code":"ABCD2345","state":"joined","rev":4,
            "view":{"id":"r","title":"Dune","code":"ABCD2345","hostOnly":true,
                "playback":{"playing":false,"atMs":1200,"hostMs":10,"seq":2,"by":"g","what":"paused",
                    "media":{"kind":"movie","ids":[["tmdb","1"]],"title":"Dune","runtimeMs":9000}},
                "sharing":{"on":true,"upBps":6000000,"fits":true},
                "members":[{"id":"h","name":"Sam","host":true,"here":true,"has":"own","device":"pc"}]},
            "knocks":[],"chat":[{"from":"g","name":"Ada","text":"hi","at":3}],"rev":5
        }"#).unwrap();
        let snap: Snapshot = serde_json::from_value(v).unwrap();
        assert!(snap.open && snap.view.as_ref().unwrap().host_only);
        assert_eq!(snap.view.as_ref().unwrap().playback.media.as_ref().unwrap().runtime_ms, 9000);
        assert_eq!(snap.view.as_ref().unwrap().sharing.up_bps, SHARE_UP_BPS);
        assert_eq!(snap.chat[0].text, "hi");
        assert!(snap.reaction.is_none() && snap.sync.is_none());
    }

    #[test]
    fn a_guest_cannot_control_when_only_the_host_may() {
        let mut snap = Snapshot { open: true, role: "guest".into(), state: "joined".into(), view: Some(line_view()), ..Default::default() };
        snap.view.as_mut().unwrap().host_only = false;
        assert!(may_control(&snap));
        snap.view.as_mut().unwrap().host_only = true;
        assert!(!may_control(&snap), "a guest is refused before asking core");
        snap.role = "host".into();
        assert!(may_control(&snap));
    }

    #[test]
    fn a_different_runtime_nudges_and_maps_the_room_time() {
        assert_eq!(version_nudge(7_200_000, 7_200_000), None);
        assert!(version_nudge(7_200_000, 7_680_000).unwrap().contains("8 min longer"));
        // 8 minutes longer on a 120-minute room copy: halfway through puts the longer copy halfway too.
        assert_eq!(sync_target_ms(60 * 60_000, 120 * 60_000, 128 * 60_000), 64 * 60_000);
        assert_eq!(sync_target_ms(60 * 60_000, 0, 0), 60 * 60_000, "unknown lengths are not divided");
        assert_eq!(sync_target_ms(500, 7_200_000, 7_201_000), 500, "small differences are not nudged");
        assert_eq!(sync_target_ms(i64::MAX, i64::MAX, i64::MAX), i64::MAX, "no overflow");
    }

    #[test]
    fn a_room_code_is_cleaned_and_kept_short() {
        assert_eq!(join_code_clean(" ab-cd 2345 "), "ABCD2345");
        assert_eq!(join_code_clean("12345678901234567890"), "1234567890123456");
    }

    #[test]
    fn nothing_is_asked_of_core_while_no_room_is_open() {
        clear_sent();
        let s = state();
        let mut rt = rune::Runtime::new(s, crate::ui::view, (960.0, 540.0), rune::Env::new(true, 1.0));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert!(sent_log().is_empty(), "closed sheet asks nothing");
        rt.update(|s, _| open(s));
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        assert!(sent_log().is_empty(), "the start/join sheet asks nothing until a button is pressed");
        rt.update(|s, tx| { s.pair_code_edit = TextEdit::new("abcd2345"); join_room(s, tx); });
        let log = sent_log();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].0, "/api/room/join");
        assert!(log[0].1.contains("ABCD2345"));
        assert!(snapshot(&rt.state).view.is_none());
    }

    #[test]
    fn poll_only_asks_core_once_a_room_is_open() {
        let mut s = state();
        let mut tx = Tx::default();
        clear_sent();
        assert!(!poll(&mut s, 1.0, &mut tx));
        open(&mut s);
        assert!(!poll(&mut s, 2.0, &mut tx));
        assert!(sent_log().is_empty(), "neither closed nor open start sheet polls");
        adopt(&mut s, Snapshot { open: true, role: "guest".into(), state: "joined".into(), ..Default::default() });
        let _ = poll(&mut s, 3.0, &mut tx);
        assert_eq!(sent_log().first().map(|x| x.0.as_str()), Some("/api/room"));
        // A second tick before the next poll is due does not ask again.
        clear_sent();
        let _ = poll(&mut s, 3.1, &mut tx);
        assert!(sent_log().is_empty());
    }

    #[test]
    fn an_older_snapshot_is_ignored_and_an_ended_one_draws_the_ended_state() {
        let mut s = state();
        let newer = Snapshot { open: true, role: "host".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 5, view: Some(line_view()), ..Default::default() };
        adopt(&mut s, newer);
        let older = Snapshot { open: true, role: "host".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 4, ..Default::default() };
        assert!(!adopt(&mut s, older));
        assert_eq!(snapshot(&s).rev, 5, "a late answer from before the newer one is not adopted");
        adopt(&mut s, Snapshot { open: false, ended: true, state: "ended".into(), code: "ABCD2345".into(), rev: 6, ..Default::default() });
        assert_eq!(stage(&s), Stage::Ended);
    }

    #[test]
    fn pause_and_jump_are_named_from_the_room() {
        let v = line_view();
        assert_eq!(actor_line(&v), "Ada paused at 12:04");
        assert_eq!(name_of(&v.members, "h"), "Sam");
        assert_eq!(name_of(&v.members, "nobody"), "Someone");
    }
}
