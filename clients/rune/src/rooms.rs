//! Watch together: the room this app is in, as core's `/api/room` tells it (rust/core/src/rooms/net.rs), and the
//! small state the screen keeps between redraws. Core owns the connection, the room order and the clock; this file
//! only asks it to start, join, play, pause, jump, chat and leave, and follows what it says the room is doing.
//! Nothing here asks core anything until someone presses a room control or a room is already open.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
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

#[cfg(test)]
thread_local! { static SNAPSHOT_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn snapshot_clones() -> usize { SNAPSHOT_CLONES.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_snapshot_clones() { SNAPSHOT_CLONES.with(|c| c.set(0)); }

#[cfg(test)]
thread_local! { static MEDIA_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn media_builds() -> usize { MEDIA_BUILDS.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_media_builds() { MEDIA_BUILDS.with(|c| c.set(0)); }

#[cfg(test)]
thread_local! {
    static MEDIA_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MEDIA_DEBUGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn media_clones() -> usize { MEDIA_CLONES.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn media_debugs() -> usize { MEDIA_DEBUGS.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_media_copies() {
    MEDIA_CLONES.with(|c| c.set(0));
    MEDIA_DEBUGS.with(|c| c.set(0));
}

#[cfg(test)]
thread_local! {
    static TOAST_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REACTION_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn toast_clones() -> usize { TOAST_CLONES.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn reaction_clones() -> usize { REACTION_CLONES.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_room_clones() {
    TOAST_CLONES.with(|c| c.set(0));
    REACTION_CLONES.with(|c| c.set(0));
}

#[cfg(test)]
thread_local! { static HAS_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn has_keys() -> usize { HAS_KEYS.with(|c| c.get()) }

#[cfg(test)]
pub(crate) fn clear_has_keys() { HAS_KEYS.with(|c| c.set(0)); }

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// The guest's one local address for the host's stream while sharing is on.
    pub media: Option<RoomMedia>,
    /// The host's upload figure and who is being sent to, from core.
    pub share: Option<ShareState>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RoomMedia {
    pub url: String,
    pub item: String,
    pub generation: u64,
    pub live: bool,
    pub ranges: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ShareState {
    pub on: bool,
    pub upload_bps: u64,
    pub carries: u8,
    pub watching: u8,
    pub words: String,
    pub ticket: Option<String>,
    pub item: Option<String>,
}

impl Clone for Snapshot {
    fn clone(&self) -> Self {
        #[cfg(test)]
        SNAPSHOT_CLONES.with(|c| c.set(c.get() + 1));
        Snapshot {
            open: self.open,
            ended: self.ended,
            role: self.role.clone(),
            you: self.you.clone(),
            code: self.code.clone(),
            state: self.state.clone(),
            view: self.view.clone(),
            knocks: self.knocks.clone(),
            chat: self.chat.clone(),
            reaction: self.reaction.clone(),
            sync: self.sync.clone(),
            refusal: self.refusal.clone(),
            error: self.error.clone(),
            rev: self.rev,
            media: self.media.clone(),
            share: self.share.clone(),
        }
    }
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

#[derive(Default, PartialEq, Serialize, Deserialize)]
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

impl Clone for Media {
    fn clone(&self) -> Self {
        #[cfg(test)]
        MEDIA_CLONES.with(|c| c.set(c.get() + 1));
        Media {
            kind: self.kind.clone(),
            ids: self.ids.clone(),
            title: self.title.clone(),
            year: self.year,
            season: self.season,
            episode: self.episode,
            runtime_ms: self.runtime_ms,
            channel: self.channel.clone(),
        }
    }
}

impl std::fmt::Debug for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        #[cfg(test)]
        MEDIA_DEBUGS.with(|c| c.set(c.get() + 1));
        f.debug_struct("Media")
            .field("kind", &self.kind)
            .field("ids", &self.ids)
            .field("title", &self.title)
            .field("year", &self.year)
            .field("season", &self.season)
            .field("episode", &self.episode)
            .field("runtime_ms", &self.runtime_ms)
            .field("channel", &self.channel)
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Sharing {
    pub on: bool,
    pub up_bps: u64,
    pub fits: bool,
    pub ticket: Option<String>,
    pub item: Option<String>,
    pub generation: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Line {
    pub from: String,
    pub name: String,
    pub text: String,
    pub at: i64,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Reaction {
    pub from: String,
    pub name: String,
    pub what: String,
    pub at: i64,
}
impl Clone for Reaction {
    fn clone(&self) -> Self {
        #[cfg(test)]
        REACTION_CLONES.with(|c| c.set(c.get() + 1));
        Reaction { from: self.from.clone(), name: self.name.clone(), what: self.what.clone(), at: self.at }
    }
}

/// A short line shown over the player, and when it goes.
#[derive(Debug, PartialEq)]
pub(crate) struct Toast { pub text: String, pub until: f64 }

/// Something that happened in the room, kept on this screen among its messages: a reaction, or who paused or jumped.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Event {
    pub name: String,
    /// The reaction's emoji, or what they did, in words.
    pub what: String,
    pub reaction: bool,
    /// The time of the message it came after.
    pub after: i64,
}

const EVENTS: usize = 60;

fn happened(u: &mut Ui, name: String, what: String, reaction: bool, after: i64) {
    // Someone looking for a place jumps many times: the last says it.
    if !reaction && u.feed.last().is_some_and(|e| !e.reaction && e.after == after && e.name == name) { u.feed.pop(); }
    if u.feed.len() >= EVENTS { u.feed.remove(0); }
    u.feed.push(Event { name, what, reaction, after });
}
impl Clone for Toast {
    fn clone(&self) -> Self {
        #[cfg(test)]
        TOAST_CLONES.with(|c| c.set(c.get() + 1));
        Toast { text: self.text.clone(), until: self.until }
    }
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

/// Where the host's timeline put playback when this playback sequence was first seen or last reported, on this
/// device's clock. Kept across polls so a steady film is not mistaken for a seek.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Anchor {
    pub seq: u64,
    pub at_ms: i64,
    pub playing: bool,
    pub at: f64,
}

impl Anchor {
    fn expected(&self, now: f64) -> i64 {
        if self.playing { self.at_ms.saturating_add(((now - self.at).max(0.0) * 1000.0) as i64) } else { self.at_ms }
    }
}

/// What was last told to the host as this guest's `has`, kept to compare without formatting a key each poll.
#[derive(Debug, PartialEq)]
pub(crate) struct HasKey {
    has: String,
    ids: Vec<(String, String)>,
}

impl HasKey {
    fn of(has: &str, ids: &[(String, String)]) -> Self {
        #[cfg(test)]
        HAS_KEYS.with(|c| c.set(c.get() + 1));
        HasKey { has: has.to_string(), ids: ids.to_vec() }
    }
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
    /// The room's title whose own sources are being looked through, and the one found missing.
    pub lookup_for: Option<Media>,
    pub missing_for: Option<Media>,
    /// Bumps when the room or its title changes, so an answer for the old one is dropped.
    pub source_gen: u64,
    /// Don't look again before this time after a failed ask (never a loop on the error).
    pub source_after: f64,
    /// Whether core was last told this guest's player is buffering.
    pub waiting_sent: Option<bool>,
    /// A rejoined guest sends its waiting state once even when not buffering, since core cleared it on the drop.
    pub waiting_resend: bool,
    /// The host's own player was buffering, so when it lands it catches up without reporting a jump.
    pub host_waiting: bool,
    /// Where the host's timeline is expected to be, for the playback sequence currently shown.
    pub anchor: Option<Anchor>,
    /// The last playback sequence the host's player has followed from someone else's command.
    pub host_seen: u64,
    /// One host report is out; no second one until its answer lands.
    pub report_in_flight: bool,
    /// The room's follow is moving our player: its own seek is not a person's to report.
    pub following: bool,
    /// A guest's own play/pause or seek is with the host: the playback sequence and refusal then, so an old
    /// timeline does not undo it before the host answers.
    pub guest_hold: Option<(u64, Option<String>)>,
    pub toast: Option<Toast>,
    pub reaction_at: Option<f64>,
    pub reaction: Option<Reaction>,
    /// The last `has` sent for the current title, so the room is told once.
    pub told_has: Option<HasKey>,
    pub tick: f64,
    /// Pairing's code field is borrowed while the room sheet is open; the old value is put back on close.
    /// Someone put the player's sidebar away: the room goes on, and its button and one bubble are left.
    pub side_hidden: bool,
    /// The room's code, the host's switches and the way out are unfolded.
    pub settings: bool,
    /// What happened between the messages, newest last.
    pub feed: Vec<Event>,
    /// When the last message from someone else came.
    pub said_at: Option<f64>,
    /// Made-up sample only: what the guest's copy is, since no player is open in the still.
    pub sample_own: Option<Own>,
    /// The control that opened the sheet: where Back or Close returns the remote's focus.
    pub back_to: Option<&'static str>,
}

thread_local! {
    static ROOM: RefCell<Ui> = RefCell::new(Ui::default());
    static CALLBACK_NOW: Cell<Option<f64>> = const { Cell::new(None) };
}

fn ui<R>(f: impl FnOnce(&mut Ui) -> R) -> R {
    ROOM.with(|r| f(&mut r.borrow_mut()))
}

/// The room's clock at this moment: a callback's own frame clock while an answer is landing, else the screen's.
fn room_now(s: &State) -> f64 { CALLBACK_NOW.with(|c| c.get()).unwrap_or(s.clock) }

struct AtNow(Option<f64>);
impl AtNow {
    fn new(now: f64) -> Self { AtNow(CALLBACK_NOW.with(|c| c.replace(Some(now)))) }
}
impl Drop for AtNow {
    fn drop(&mut self) { CALLBACK_NOW.with(|c| c.set(self.0)); }
}

/// Runs a network answer under the clock of the frame that delivered it, never the clock of the last poll.
fn at_now<R>(now: f64, f: impl FnOnce() -> R) -> R {
    let _at = AtNow::new(now);
    f()
}

#[cfg(test)]
thread_local! {
    static SENT: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    static SNAP_GETS: RefCell<Vec<(String, Box<dyn FnOnce(&mut State, Result<Snapshot, String>, f64) + Send>)>> = const { RefCell::new(Vec::new()) };
    static JSON_GETS: RefCell<Vec<(String, Box<dyn FnOnce(&mut State, Result<Value, String>, f64) + Send>)>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn sent_log() -> Vec<(String, String)> { SENT.with(|q| q.borrow().clone()) }

#[cfg(test)]
pub(crate) fn clear_sent() {
    // Requests still out stay answerable: only what was sent is forgotten.
    SENT.with(|q| q.borrow_mut().clear());
}

/// Answers a JSON GET the app asked for, through the callback it registered. Used by the screen tests too.
#[cfg(test)]
pub(crate) fn answer_room_get_at(s: &mut State, prefix: &str, value: Result<Value, String>, now: f64) -> String {
    let found = JSON_GETS.with(|q| {
        let mut all = q.borrow_mut();
        let at = all.iter().position(|(path, _)| path.starts_with(prefix))?;
        Some(all.remove(at))
    });
    let (path, apply) = found.unwrap_or_else(|| panic!("no JSON GET starting {prefix}: {:?}", sent_log()));
    apply(s, value, now);
    path
}

#[cfg(test)]
pub(crate) fn answer_room_get(s: &mut State, prefix: &str, value: Result<Value, String>) -> String {
    let now = s.clock;
    answer_room_get_at(s, prefix, value, now)
}

#[cfg(test)]
fn answer_snap_at(s: &mut State, prefix: &str, value: Result<Snapshot, String>, now: f64) -> String {
    let found = SNAP_GETS.with(|q| {
        let mut all = q.borrow_mut();
        let at = all.iter().position(|(path, _)| path.starts_with(prefix))?;
        Some(all.remove(at))
    });
    let (path, apply) = found.unwrap_or_else(|| panic!("no snapshot GET starting {prefix}: {:?}", sent_log()));
    apply(s, value, now);
    path
}

#[cfg(test)]
fn answer_snap(s: &mut State, prefix: &str, value: Result<Snapshot, String>) -> String {
    let now = s.clock;
    answer_snap_at(s, prefix, value, now)
}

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
        crate::net::post_then(&s.handle, path, text, move |s, r, tx| at_now(tx.clock(), || apply(s, r)));
    }
}

fn get(s: &State, path: String, apply: impl FnOnce(&mut State, Result<Snapshot, String>) + Send + 'static) {
    #[cfg(test)]
    {
        let _ = s;
        SENT.with(|q| q.borrow_mut().push((path.clone(), String::new())));
        SNAP_GETS.with(|q| q.borrow_mut().push((path, Box::new(move |s, r, now| at_now(now, || apply(s, r))))));
    }
    #[cfg(not(test))]
    {
        let _ = &path;
        crate::net::get(&s.handle, &path, move |s, r: Result<Snapshot, String>, tx| at_now(tx.clock(), || apply(s, r)));
    }
}

/// A GET whose answer is read as JSON here (a source list, live listings or the room title search), not a snapshot.
fn get_json(s: &State, path: String, apply: impl FnOnce(&mut State, Result<Value, String>) + Send + 'static) {
    #[cfg(test)]
    {
        let _ = s;
        SENT.with(|q| q.borrow_mut().push((path.clone(), String::new())));
        JSON_GETS.with(|q| q.borrow_mut().push((path, Box::new(move |s, r, now| at_now(now, || apply(s, r))))));
    }
    #[cfg(not(test))]
    {
        crate::net::get::<Value>(&s.handle, &path, move |s, r, tx| at_now(tx.clock(), || apply(s, r)));
    }
}

/// Forgets everything kept for a room. Used when the app launches afresh and by tests.
pub(crate) fn reset() {
    ui(|u| *u = Ui::default());
}

/// Drops any room answer still on its way: after leaving, or when a newer ask has taken over.
fn invalidate_poll() {
    ui(|u| {
        u.poll_gen = u.poll_gen.wrapping_add(1);
        u.polling = false;
        u.source_gen = u.source_gen.wrapping_add(1);
        u.lookup_for = None;
        u.missing_for = None;
        u.source_after = 0.0;
        u.waiting_sent = None;
    });
}

pub(crate) fn is_open(s: &State) -> bool { ui(|u| u.open) }

pub(crate) fn snapshot(s: &State) -> Snapshot { ui(|u| u.snapshot.clone()) }

/// Reads the screen's room state without copying it; `f` must not call back into the room's state.
pub(crate) fn with_room<R>(f: impl FnOnce(&Ui) -> R) -> R {
    ROOM.with(|r| f(&r.borrow()))
}

/// Reads the last snapshot without copying it; `f` must not call back into the room's state.
pub(crate) fn with_snapshot<R>(f: impl FnOnce(&Snapshot) -> R) -> R {
    with_room(|u| f(&u.snapshot))
}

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
    ui(|u| u.toast.as_ref().filter(|t| t.until > now).map(|t| t.text.clone()))
}

pub(crate) fn reaction(s: &State) -> Option<Reaction> {
    let now = s.clock;
    ui(|u| u.reaction.clone().filter(|_| u.reaction_at.is_some_and(|at| now - at < 4.0)))
}

/// What stage the screen is in, from the join form and core's last snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage { Off, Join, Starting, Waiting, Connecting, Reconnecting, InRoom, Refused, Ended, Failed }

pub(crate) fn stage(_s: &State) -> Stage { with_room(stage_of) }

pub(crate) fn stage_of(u: &Ui) -> Stage {
    let snap = &u.snapshot;
    if u.made_up {
        if snap.state == "ended" { return Stage::Ended; }
        if snap.open && snap.role == "guest" && snap.state == "waiting" { return Stage::Waiting; }
        if snap.open && snap.role == "guest" && snap.state == "connecting" { return Stage::Connecting; }
        if snap.open && snap.role == "guest" && snap.state == "reconnecting" { return Stage::Reconnecting; }
        if snap.open && snap.view.is_some() { return Stage::InRoom; }
        if u.join_form { return Stage::Join; }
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
        _ => if u.join_form { Stage::Join } else { Stage::Off },
    }
}

/// Opens the panel, with nothing typed yet.
pub(crate) fn open(s: &mut State) {
    ui(|u| {
        if u.open { return; }
        u.open = true;
        u.back_to = None;
        u.notice = None;
        u.confirm_share = false;
        u.join_form = false;
    });
    s.room_code_edit = TextEdit::new("");
}

fn close_panel(_: &mut State) {
    ui(|u| {
        u.open = false;
        u.join_form = false;
        u.confirm_share = false;
        u.notice = None;
        u.settings = false;
    });
}

/// Closing the sheet alone. The room, if any, stays open and keeps following core.
pub(crate) fn close(s: &mut State) { close_panel(s); }

/// Remembers the control that opened the sheet, so closing it returns the remote's focus there.
pub(crate) fn opened_from(key: &'static str) { ui(|u| u.back_to = Some(key)); }

/// Returns the remote's focus to the control that opened the sheet, bringing the player's controls back if they hid
/// while it was open (the button may be behind More).
fn focus_back(s: &mut State, tx: &mut Tx) {
    let key = ui(|u| u.back_to.take());
    if !(crate::ui::on_tv() || tx.focus_visible()) { return; }
    // The room's own button moves in and out of More as the row gets its width back; Devices is always in it, but for a
    // phone, which has More.
    let key = key.unwrap_or(if s.play.is_none() { "watch-together" } else if crate::ui::phone_layout() && !crate::ui::on_tv() { "player-more" } else { "player-devices" });
    let clock = s.clock;
    if let Some(p) = &mut s.play {
        p.tv_controls_hidden = false;
        p.shown_until = clock + 3.0;
    }
    tx.focus_when_shown(key, true);
}

/// Closes the sheet and hands the remote back to the button that opened it.
pub(crate) fn close_sheet(s: &mut State, tx: &mut Tx) {
    close_panel(s);
    focus_back(s, tx);
}

/// Back closes the room sheet only; the page or player keeps its usual Back. Leaving or ending the room is the
/// room's own button, so backing out of a film or page never destroys a host's room for everyone.
pub(crate) fn back(s: &mut State, tx: &mut Tx) -> bool {
    let (open, join, in_room) = ui(|u| (u.open, u.join_form, u.snapshot.open || u.made_up && u.snapshot.view.is_some()));
    if !open { return false; }
    if join && !in_room {
        ui(|u| { u.join_form = false; u.notice = None; });
        if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-join-open", true); }
    } else {
        close_sheet(s, tx);
    }
    true
}

/// The room's own key handling: Back closes the sheet and otherwise goes on to the screen. Other keys go on too.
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
    let code = join_code_clean(code);
    format!("Join me on zedTV Watch together with code {code}: https://zedtv.jask-aran.com/r/{code}")
}

fn fault(s: &mut State, words: impl Into<String>) { ui(|u| u.notice = Some(words.into())); }

fn snapshot_of(v: &Value) -> Option<Snapshot> {
    if v.get("open").is_none() && v.get("rev").is_none() && v.get("state").is_none() { return None; }
    serde_json::from_value(v.clone()).ok()
}

/// Short plain words for a room call that came back as an HTTP failure, so a wrong or expired code, being signed
/// out and a room already open do not all read as a network failure. Never shows an address, key or raw error.
fn room_failure(why: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(why) {
        if let Some(e) = v["error"].as_str().filter(|e| !e.is_empty()) { return e.chars().take(120).collect(); }
    }
    let code = why.split(|c: char| !c.is_ascii_digit()).filter(|s| s.len() == 3)
        .find_map(|s| s.parse::<u16>().ok()).filter(|c| (400..=599).contains(c));
    match code.unwrap_or(0) {
        400 => "The room request wasn't understood.".into(),
        401 => "Sign in to use watch together.".into(),
        403 => "Only the host can do that.".into(),
        404 => "That room code has expired or doesn't exist.".into(),
        409 => "A room is already open, or this one has ended.".into(),
        413 => "That message is too long.".into(),
        429 => "Too many requests. Try again shortly.".into(),
        c if (500..=599).contains(&c) => "The room service had a problem. Try again.".into(),
        _ => "Can't reach the room service.".into(),
    }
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
                    u.anchor = None;
                    u.host_seen = 0;
                    u.report_in_flight = false;
                    u.following = false;
                    u.guest_hold = None;
                    u.lookup_for = None;
                    u.missing_for = None;
                    u.source_gen = u.source_gen.wrapping_add(1);
                    u.source_after = 0.0;
                    u.waiting_sent = None;
                    u.waiting_resend = false;
                    u.host_waiting = false;
                });
                close_panel(s);
            }
        }
        Err(why) => fault(s, room_failure(&why)),
    }
}

/// Adopts one snapshot from core, setting the short-lived pause/seek toast and reaction when they changed.
pub(crate) fn adopt(s: &mut State, snap: Snapshot) -> bool {
    let now = room_now(s);
    let was_in = in_room(s);
    let changed = ui(|u| {
        if u.snapshot.open && u.snapshot.code == snap.code && u.snapshot.rev > snap.rev { return false; }
        u.snap_at = now;
        let same_room = u.snapshot.open && u.snapshot.code == snap.code && u.snapshot.state == snap.state;
        let rejoined = u.snapshot.open && u.snapshot.code == snap.code && u.snapshot.state == "reconnecting" && snap.state == "joined";
        if u.snapshot.code != snap.code { u.feed.clear(); u.said_at = None; u.settings = false; }
        if same_room && snap.chat.last().is_some_and(|l| l.from != snap.you && u.snapshot.chat.last() != Some(l)) { u.said_at = Some(now); }
        if !same_room {
            u.host_seen = 0; u.report_in_flight = false; u.anchor = None; u.guest_hold = None;
            u.waiting_sent = None; u.waiting_resend = false; u.host_waiting = false;
        }
        if rejoined { u.waiting_resend = true; }
        // Another title or another room: an answer about the old one must not open it, and a title found missing
        // before is looked for afresh.
        if !same_room || snapshot_media(&u.snapshot) != snapshot_media(&snap) {
            u.source_gen = u.source_gen.wrapping_add(1);
            u.lookup_for = None;
            u.missing_for = None;
            u.source_after = 0.0;
        }
        if snap.state == "ended" || snap.ended || !snap.open {
            u.lookup_for = None;
            u.missing_for = None;
            u.source_after = 0.0;
        }
        match snap.view.as_ref().map(|v| &v.playback) {
            Some(p) if p.media.is_some() => {
                if u.anchor.is_none_or(|a| a.seq != p.seq) {
                    u.anchor = Some(Anchor { seq: p.seq, at_ms: p.at_ms, playing: p.playing, at: now });
                }
            }
            _ => u.anchor = None,
        }
        let old_seq = u.snapshot.view.as_ref().map_or(0, |v| v.playback.seq);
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
                    u.toast = Some(Toast { text: format!("{name} {verb}"), until: now + 4.0 });
                    let after = snap.chat.last().map_or(i64::MIN, |l| l.at);
                    happened(u, name, verb, false, after);
                }
            }
        }
        if snap.reaction.is_some() && snap.reaction != u.snapshot.reaction {
            u.reaction = snap.reaction.clone();
            u.reaction_at = Some(now);
            if let Some(r) = &snap.reaction {
                let after = snap.chat.last().map_or(i64::MIN, |l| l.at);
                happened(u, if r.name.is_empty() { "Someone".into() } else { r.name.clone() }, react_emoji(&r.what).into(), true, after);
            }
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
        if snap.state != u.snapshot.state || snap.code != u.snapshot.code { u.told_has = None; }
        let changed = u.snapshot != snap;
        u.snapshot = snap;
        changed
    });
    if !was_in && in_room(s) { entered(s); }
    changed
}

/// The room began: what it was begun from makes way for the room itself, beside the film or over the page.
fn entered(s: &mut State) {
    ui(|u| { u.side_hidden = false; u.join_form = false; });
    #[cfg(linked)]
    if s.devices.open {
        crate::devices::close(s);
        if s.play.is_none() { ui(|u| u.open = true); }
    }
}

/// Whether the player gives the room a part of its window.
pub(crate) fn beside(s: &State) -> bool { with_room(|u| in_room_of(u) && !u.side_hidden) && s.play.is_some() && !s.small }

/// Shows the player's sidebar, or puts it away.
pub(crate) fn show_side(s: &mut State, on: bool) {
    ui(|u| { u.side_hidden = !on; u.said_at = None; });
    if !on { close_panel(s); }
}

pub(crate) fn fold_settings() { ui(|u| u.settings = !u.settings); }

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

/// The address opens the stream. The key remembers which copy the player opened, even after a new snapshot.
fn room_reference(item: &Playing) -> Option<(u64, &str)> {
    item.room_media.as_ref()?;
    let (generation, identity) = item.media_key.strip_prefix("room|")?.split_once('|')?;
    Some((generation.parse().ok()?, identity))
}

fn item_live(item: &Playing) -> bool {
    item.media_key.starts_with("live|") || item.media_key.starts_with("live:")
        || room_reference(item).is_some_and(|(_, identity)| identity.starts_with("Live|"))
}

fn item_kind(item: &Playing) -> &'static str {
    if item_live(item) { "live" } else if item.show { "episode" } else { "movie" }
}

fn item_runtime_ms(item: &Playing, duration: f64) -> i64 {
    if item_live(item) { 0 } else { (duration.max(0.0) * 1000.0) as i64 }
}

/// The channel a live item is known by: its name when the player has one (subtitle), else its stream key.
fn item_channel(item: &Playing) -> Option<&str> {
    if !item_live(item) { return None; }
    Some(item.subtitle.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(item.media_key.as_str()))
}

/// The title in a snapshot, read in place so a quiet poll or frame does not copy it.
fn snapshot_media(snap: &Snapshot) -> Option<&Media> {
    snap.view.as_ref()?.playback.media.as_ref()
}

/// Whether `text` is `n` as [`i64::to_string`] writes it, without making the String.
fn int_is(n: i64, text: &str) -> bool {
    let mut buf = [0u8; 20];
    let negative = n < 0;
    let mut left = n.unsigned_abs();
    let mut at = buf.len();
    loop {
        at -= 1;
        buf[at] = b'0' + (left % 10) as u8;
        left /= 10;
        if left == 0 { break; }
    }
    if negative {
        if at == 0 { return false; }
        at -= 1;
        buf[at] = b'-';
    }
    &buf[at..] == text.as_bytes()
}

/// Turns the app's playing item into the small description core shares. No URL or path crosses here.
pub(crate) fn media_of(item: &Playing, duration: f64) -> Media {
    #[cfg(test)]
    MEDIA_BUILDS.with(|c| c.set(c.get() + 1));
    let live = item_live(item);
    let mut ids = Vec::new();
    if item.media_key.starts_with("own:") {
        // A file of one's own is identified by its key so the host core can find and send it.
        ids.push(("key".into(), item.media_key.clone()));
    } else if let Some(tmdb) = item.tmdb {
        ids.push(("tmdb".into(), tmdb.to_string()));
    } else if !item.media_key.is_empty() {
        ids.push(("key".into(), item.media_key.clone()));
    }
    Media {
        kind: item_kind(item).into(),
        ids,
        title: item.title.clone(),
        year: None,
        season: item.season.map(|v| v as i32),
        episode: item.episode.map(|v| v as i32),
        runtime_ms: item_runtime_ms(item, duration),
        channel: live.then(|| item_channel(item).unwrap_or(item.media_key.as_str()).to_string()),
    }
}

/// How the item's one id, as `media_of` writes it, sits against the room's ids: whether one matches, and whether
/// the room carries that id's namespace at all. A shared namespace with no match is another work, not a title match.
fn room_id_match(item: &Playing, room: &Media) -> (bool, bool) {
    let key_only = item.media_key.starts_with("own:") || item.tmdb.is_none();
    if key_only && !item.media_key.is_empty() {
        let shared = room.ids.iter().any(|(k, v)| k.as_str() == "key" && !v.is_empty());
        let matched = room.ids.iter().any(|(k, v)| k.as_str() == "key" && v.as_str() == item.media_key.as_str());
        (matched, shared)
    } else if let Some(tmdb) = item.tmdb {
        let shared = room.ids.iter().any(|(k, v)| k.as_str() == "tmdb" && !v.is_empty());
        let matched = room.ids.iter().any(|(k, v)| k.as_str() == "tmdb" && int_is(tmdb, v));
        (matched, shared)
    } else {
        (false, false)
    }
}

/// Whether this device's item is the same work the room watches: live by channel, episodes by season and episode,
/// and films or episodes by shared id or title, without building a `Media` to compare.
fn same_playing(item: &Playing, duration: f64, room: &Media) -> bool {
    if item.room_media.is_some() {
        return room_reference(item).is_some_and(|(_, identity)| identity == media_ident(room));
    }
    let kind = item_kind(item);
    if kind != room.kind.as_str() { return false; }
    if kind == "live" {
        return room.channel.as_deref() == item_channel(item)
            || !item.title.is_empty() && item.title.eq_ignore_ascii_case(&room.title);
    }
    if kind == "episode"
        && (room.season != item.season.map(|v| v as i32) || room.episode != item.episode.map(|v| v as i32))
    {
        return false;
    }
    let (matched, shared) = room_id_match(item, room);
    matched || !shared && !item.title.is_empty() && item.title.eq_ignore_ascii_case(&room.title)
}

/// Whether a title-only match is another cut of the same film or the same episode, not another episode or channel.
fn same_cut_playing(item: &Playing, room: &Media) -> bool {
    if item.room_media.is_some() { return false; }
    let kind = item_kind(item);
    if kind != room.kind.as_str() || kind == "live" { return false; }
    let (matched, shared) = room_id_match(item, room);
    if shared && !matched { return false; }
    if kind == "episode" { return room.season == item.season.map(|v| v as i32) && room.episode == item.episode.map(|v| v as i32); }
    true
}

/// Whether `media_of(item, duration)` would equal `m`, read without building the copy.
fn media_matches(item: &Playing, duration: f64, m: &Media) -> bool {
    let ids_ok = if item.media_key.starts_with("own:") {
        m.ids.len() == 1 && m.ids[0].0 == "key" && m.ids[0].1 == item.media_key
    } else {
        match item.tmdb {
            Some(tmdb) => m.ids.len() == 1 && m.ids[0].0 == "tmdb" && !m.ids[0].1.is_empty() && int_is(tmdb, &m.ids[0].1),
            None if !item.media_key.is_empty() => m.ids.len() == 1 && m.ids[0].0 == "key" && m.ids[0].1 == item.media_key,
            None => m.ids.is_empty(),
        }
    };
    ids_ok
        && m.kind == item_kind(item)
        && m.title == item.title
        && m.year.is_none()
        && m.season == item.season.map(|v| v as i32)
        && m.episode == item.episode.map(|v| v as i32)
        && m.runtime_ms == item_runtime_ms(item, duration)
        && m.channel.as_deref() == item_channel(item)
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

pub(crate) fn situation_in(u: &Ui, s: &State) -> Own {
    let snap = &u.snapshot;
    let Some(v) = &snap.view else { return Own::Looking; };
    let Some(room) = &v.playback.media else { return Own::Looking; };
    if let Some(sample) = &u.sample_own {
        if u.made_up { return sample.clone(); }
    }
    if v.members.iter().any(|m| m.id == snap.you && m.has == "host_stream") {
        return Own::HostStream;
    }
    if s.play.as_ref().is_some_and(|p| playing_stream(&p.item, snap)) {
        return Own::HostStream;
    }
    let missing = u.missing_for.as_ref() == Some(room);
    let looking = u.lookup_for.as_ref() == Some(room);
    let Some(play) = &s.play else {
        return if u.made_up || missing { Own::Missing } else { Own::Looking };
    };
    let runtime_ms = item_runtime_ms(&play.item, play.duration);
    if play.item.room_media.is_none() && same_playing(&play.item, play.duration, room) {
        if let Some(words) = version_nudge(runtime_ms, room.runtime_ms) {
            return Own::OtherVersion(words);
        }
        return Own::Own;
    }
    if missing { return Own::Missing; }
    if looking { return Own::Looking; }
    if same_cut_playing(&play.item, room) && !play.item.title.is_empty() && play.item.title.eq_ignore_ascii_case(&room.title) {
        if let Some(words) = version_nudge(runtime_ms, room.runtime_ms) {
            return Own::OtherVersion(words);
        }
        return Own::OtherVersion("Different version. Time is nudged to match.".into());
    }
    Own::Missing
}

pub(crate) fn situation(s: &State) -> Own { ui(|u| situation_in(u, s)) }

/// What the player's room layer draws from, copied small: not the chat or members.
pub(crate) struct Chrome {
    pub in_room: bool,
    pub code: String,
    pub toast: Option<String>,
    pub reaction: Option<Reaction>,
    pub situation: Own,
    pub live_title: Option<String>,
}

/// What the player's room layer draws from, still in the room's screen state.
pub(crate) struct ChromeRef<'a> {
    pub in_room: bool,
    pub code: &'a str,
    pub toast: Option<&'a str>,
    pub reaction: Option<&'a Reaction>,
    /// What happened last, where it's still news: whose (nobody's where the words say it), what, and whether it's a reaction.
    pub news: Option<(&'a str, &'a str, bool)>,
    pub situation: Own,
    pub live_title: Option<&'a str>,
}

fn in_room_of(u: &Ui) -> bool {
    let snap = &u.snapshot;
    (snap.open || u.made_up && snap.view.is_some()) && snap.view.is_some()
}

fn chrome_ref<'a>(u: &'a Ui, s: &State, now: f64) -> ChromeRef<'a> {
    let snap = &u.snapshot;
    let in_room = in_room_of(u);
    ChromeRef {
        in_room,
        code: if in_room { snap.code.as_str() } else { "" },
        toast: u.toast.as_ref().filter(|t| t.until > now).map(|t| t.text.as_str()),
        reaction: u.reaction.as_ref().filter(|_| u.reaction_at.is_some_and(|at| now - at < 4.0)),
        news: [
            snap.chat.last().zip(u.said_at).filter(|(_, at)| now - at < 6.0).map(|(l, at)| (at, (l.name.as_str(), l.text.as_str(), false))),
            u.reaction.as_ref().zip(u.reaction_at).filter(|(_, at)| now - at < 4.0).map(|(r, at)| (at, (r.name.as_str(), react_emoji(&r.what), true))),
            u.toast.as_ref().filter(|t| t.until > now).map(|t| (t.until - 4.0, ("", t.text.as_str(), false))),
        ].into_iter().flatten().max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, news)| news).filter(|_| in_room),
        situation: situation_in(u, s),
        live_title: snap.view.as_ref()
            .filter(|v| v.playback.media.as_ref().is_some_and(|m| m.kind == "live"))
            .map(|v| v.title.as_str()),
    }
}

/// Reads what the player's room layer draws from without copying it; `f` must not call back into the room's state.
pub(crate) fn with_chrome<R>(s: &State, f: impl FnOnce(ChromeRef<'_>) -> R) -> R {
    let now = s.clock;
    with_room(|u| f(chrome_ref(u, s, now)))
}

pub(crate) fn in_room(s: &State) -> bool { with_room(in_room_of) }

pub(crate) fn chrome(s: &State) -> Chrome {
    with_chrome(s, |c| Chrome {
        in_room: c.in_room,
        code: c.code.to_string(),
        toast: c.toast.map(str::to_string),
        reaction: c.reaction.cloned(),
        situation: c.situation,
        live_title: c.live_title.map(str::to_string),
    })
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

pub(crate) fn react_emoji(what: &str) -> &'static str {
    match what { "heart" => "❤️", "laugh" => "😂", "wow" => "😮", "sad" => "😢", "clap" => "👏", "fire" => "🔥", _ => "👍" }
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
    if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-leave", true); }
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
    let code = join_code_clean(&s.room_code_edit.text);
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
    if crate::ui::on_tv() || tx.focus_visible() { tx.focus_when_shown("room-leave", true); }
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
    let ended = ui(|u| u.snapshot.ended);
    ui(|u| u.notice = None);
    if ended {
        invalidate_poll();
        ui(|u| u.snapshot = Snapshot::default());
        close_sheet(s, tx);
        return;
    }
    invalidate_poll();
    post(s, "/api/room/leave", json!({}), apply_reply);
    if let Some(p) = &mut s.play { p.tv_controls_hidden = false; }
    close_sheet(s, tx);
}

fn denied_control(s: &State) -> Option<String> {
    ui(|u| (!may_control(&u.snapshot)).then(|| u.snapshot.view.as_ref().map_or_else(|| "the host".into(), host_name)))
}

fn control(s: &mut State, path: &'static str, body: Value) {
    if let Some(name) = denied_control(s) {
        fault(s, format!("Only {name} can control"));
        return;
    }
    if ui(|u| u.made_up) { return; }
    post(s, path, body, apply_reply);
}

pub(crate) fn toggle_play(s: &mut State, on: bool, tx: &mut Tx) {
    if let Some(name) = denied_control(s) {
        fault(s, format!("Only {name} can control"));
        return;
    }
    if ui(|u| { if u.made_up { u.notice = None; } u.made_up }) { return; }
    post(s, "/api/room/play", json!({ "playing": on }), apply_reply);
    let _ = tx;
}

pub(crate) fn jump_to(s: &mut State, at_ms: i64, tx: &mut Tx) {
    let _ = tx;
    control(s, "/api/room/jump", json!({ "atMs": at_ms.max(0) }));
}

pub(crate) fn set_host_only(s: &mut State, on: bool) {
    if ui(|u| u.snapshot.role != "host") { return; }
    if ui(|u| u.made_up) { ui(|u| { if let Some(v) = u.snapshot.view.as_mut() { v.host_only = on; } }); return; }
    post(s, "/api/room/host-only", json!({ "on": on }), apply_reply);
}

pub(crate) fn ask_share(s: &State) { ui(|u| u.confirm_share = true); }
pub(crate) fn cancel_share(s: &State) { ui(|u| u.confirm_share = false); }

pub(crate) fn set_sharing(s: &mut State, on: bool) {
    if ui(|u| u.snapshot.role != "host") { return; }
    ui(|u| u.confirm_share = false);
    if ui(|u| u.made_up) {
        ui(|u| { if let Some(v) = u.snapshot.view.as_mut() { if on { v.sharing.on = true; } else { v.sharing = Sharing::default(); } } });
        return;
    }
    let body = json!({ "on": on, "upBps": SHARE_UP_BPS, "fits": share_fits(SHARE_UP_BPS, SHARE_WANT_BPS) });
    post(s, "/api/room/share", body, apply_reply);
}

pub(crate) fn send_chat(s: &mut State, text: &str) {
    let text = text.chars().take(500).collect::<String>();
    if text.trim().is_empty() { return; }
    if ui(|u| u.made_up) {
        let at = s.clock as i64;
        ui(|u| {
            let me = u.snapshot.you.clone();
            let name = u.snapshot.view.as_ref().and_then(|v| v.members.iter().find(|m| m.id == me).map(|m| m.name.clone())).unwrap_or_else(|| "You".into());
            if u.snapshot.chat.len() >= 100 { u.snapshot.chat.remove(0); }
            u.snapshot.chat.push(Line { from: me, name, text: text.trim().to_string(), at });
        });
        return;
    }
    post(s, "/api/room/chat", json!({ "text": text.trim() }), apply_reply);
}

pub(crate) fn send_chat_field(s: &mut State) {
    let text = s.room_chat_edit.text.clone();
    if text.trim().is_empty() { return; }
    if !ui(|u| u.made_up) { s.room_chat_edit = TextEdit::new(""); }
    send_chat(s, &text);
}

pub(crate) fn react(s: &mut State, what: &str) {
    if !REACTIONS.contains(&what) { return; }
    if ui(|u| u.made_up) {
        let at = s.clock as i64;
        ui(|u| {
            let me = u.snapshot.you.clone();
            let name = u.snapshot.view.as_ref().and_then(|v| v.members.iter().find(|m| m.id == me).map(|m| m.name.clone())).unwrap_or_else(|| "You".into());
            let after = u.snapshot.chat.last().map_or(i64::MIN, |l| l.at);
            happened(u, name.clone(), react_emoji(what).into(), true, after);
            u.snapshot.reaction = Some(Reaction { from: me, name, what: what.into(), at });
            u.reaction = u.snapshot.reaction.clone();
            u.reaction_at = Some(s.clock);
        });
        return;
    }
    post(s, "/api/room/react", json!({ "what": what }), apply_reply);
}

/// The host sends what the room is watching live (a game or channel), so every guest switches to their own copy.
pub(crate) fn share_live(s: &mut State, tx: &mut Tx) {
    if ui(|u| u.snapshot.role != "host") { return; }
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

/// While a room's own follow moves the player, a seek is the room's and not something to tell the room again.
struct Following;
impl Following {
    fn new() -> Self { ui(|u| u.following = true); Following }
}
impl Drop for Following {
    fn drop(&mut self) { ui(|u| u.following = false); }
}

/// A player that is loading or stopped for more of its stream. As `Follower::step` leaves a waiting player alone,
/// nothing here asks it to play, pause or seek until it has landed.
fn waiting(p: &crate::Play) -> bool { p.loading() || p.stalled() }

/// The host's own player follows a command someone else made, so the host's player never looks out of step and
/// reports the guest's pause or seek back over it. Only a newer sequence made by another member is applied.
pub(crate) fn follow_host(s: &mut State, now: f64) -> bool {
    let plan = ui(|u| {
        let snap = &u.snapshot;
        if snap.role != "host" || snap.state != "joined" { return None; }
        let v = snap.view.as_ref()?;
        let p = &v.playback;
        let room = p.media.as_ref()?;
        if p.by.is_empty() || p.by == snap.you { return None; }
        if u.host_seen >= p.seq { return None; }
        // Live is only kept in step when the host sends their stream.
        if room.kind == "live" && !v.sharing.on {
            u.host_seen = p.seq;
            return None;
        }
        let play = s.play.as_ref()?;
        if play.error.is_some() || waiting(play) { return None; }
        u.host_seen = p.seq;
        if !same_playing(&play.item, play.duration, room) { return None; }
        let room_ms = match u.anchor {
            Some(a) if a.seq == p.seq => a.expected(now),
            _ => p.at_ms,
        };
        let own_dur = if play.duration > 0.0 { (play.duration * 1000.0) as i64 } else { 0 };
        let target = sync_target_ms(room_ms.max(0), room.runtime_ms, own_dur);
        let live = room.kind == "live";
        let now_ms = (play.time() * 1000.0) as i64;
        let seek = (!live && (now_ms - target).abs() > JUMP_MS).then_some(target);
        Some((seek, p.playing, p.seq, target))
    });
    let Some((seek, want_playing, seq, target)) = plan else { return false; };
    let _following = Following::new();
    let mut changed = seek.is_some();
    if let Some(target) = seek { s.seek_to(target as f64 / 1000.0); }
    if let Some(play) = s.play.as_mut() {
        if play.playing() != want_playing {
            play.toggle();
            changed = true;
        }
    }
    if changed {
        // Anchor at the state just applied so this guest command isn't echoed back; a later host change still reports.
        ui(|u| u.anchor = Some(Anchor { seq, at_ms: target, playing: want_playing, at: now }));
    }
    changed
}

/// Follows core's Follower through the snapshot: `sync` is where the room wants this player, already measured
/// against this device's clock by core. The player is only asked to play, pause or seek; small drift is left alone.
pub(crate) fn follow_guest(s: &mut State) -> bool {
    let plan = ui(|u| {
        let snap = &u.snapshot;
        if snap.role != "guest" { return None; }
        let room = snap.view.as_ref().and_then(|v| v.playback.media.as_ref())?;
        // Live is not kept in step unless the host sends their stream; each plays their own copy as it runs.
        if room.kind == "live" && !snap.view.as_ref().is_some_and(|v| v.sharing.on) { return None; }
        let sync = snap.sync.as_ref()?;
        // A guest's own action stays put until the host's answer moves the playback sequence or refuses it.
        let seq = snap.view.as_ref().map_or(0, |v| v.playback.seq);
        let keep = u.guest_hold.as_ref().is_some_and(|(held_seq, refusal)| *held_seq == seq && *refusal == snap.refusal);
        if keep { return None; }
        if u.guest_hold.is_some() { u.guest_hold = None; }
        let p = s.play.as_ref()?;
        if p.error.is_some() || waiting(p) { return None; }
        if p.item.room_media.is_some() {
            if !playing_stream(&p.item, snap) { return None; }
        } else if !same_playing(&p.item, p.duration, room) { return None; }
        let own_dur = if p.duration > 0.0 { (p.duration * 1000.0) as i64 } else { 0 };
        // `sync` was worked out when core made the snapshot; a long poll may wait for its next word, so the room's
        // place on our clock moves on while it plays.
        let elapsed = (room_now(s) - u.snap_at).max(0.0) * 1000.0;
        let room_ms = if sync.playing { sync.at_ms.saturating_add(elapsed as i64) } else { sync.at_ms };
        let target = sync_target_ms(room_ms, room.runtime_ms, own_dur);
        let now_ms = (p.time() * 1000.0) as i64;
        let seek = (room.kind != "live" && p.opened && (now_ms - target).abs() > JUMP_MS).then_some(target);
        Some((sync.playing, seek))
    });
    let Some((want_playing, seek)) = plan else { return false; };
    let _following = Following::new();
    let mut changed = false;
    if s.play.as_ref().is_some_and(|p| p.playing() != want_playing) {
        if let Some(p) = s.play.as_mut() { p.toggle(); }
        changed = true;
    }
    if let Some(target) = seek {
        s.seek_to(target as f64 / 1000.0);
        return true;
    }
    changed
}

/// Tells the host what this device has of the room's title, once per title. A guest is reported as none only after
/// its own sources were checked and lacked it; another player open meanwhile is not a missing source.
fn tell_has(s: &mut State) {
    let send = ui(|u| {
        let snap = &u.snapshot;
        if snap.role != "guest" || snap.state != "joined" { return None; }
        let media = snap.view.as_ref().and_then(|v| v.playback.media.as_ref())?;
        let has = match situation_in(&*u, &*s) {
            Own::Own => "own",
            Own::OtherVersion(_) => "other_version",
            Own::HostStream => "host_stream",
            Own::Looking => "looking",
            Own::Missing => {
                let known_none = u.missing_for.as_ref() == Some(media)
                    || u.made_up && u.sample_own.as_ref().is_some_and(|o| *o == Own::Missing);
                if known_none { "none" } else {
                    // Keep the last own/other_version for this title while another player is open; until sources are
                    // checked there is nothing missing to report.
                    let previous = u.told_has.as_ref().filter(|t| !media.ids.is_empty() && t.ids.as_slice() == media.ids.as_slice())
                        .map(|t| t.has.as_str());
                    match previous { Some("own") => "own", Some("other_version") => "other_version", _ => "looking" }
                }
            }
        };
        let ids = media.ids.as_slice();
        if u.told_has.as_ref().is_some_and(|t| t.has.as_str() == has && t.ids.as_slice() == ids) { return None; }
        let key = HasKey::of(has, ids);
        u.told_has = Some(key);
        if u.made_up { return None; }
        Some(has)
    });
    if let Some(has) = send { post(s, "/api/room/play", json!({ "has": has }), apply_reply); }
}

/// Tells the host what this player is doing when it changes: a new title, play/pause, or a seek the host's
/// timeline doesn't know about. The expectation is anchored where this sequence was first seen or last reported,
/// not on the last poll; one report is out at a time, and a guest's change is followed rather than echoed back.
fn report_host(s: &mut State, now: f64) {
    // Buffering is not the host pausing or seeking: hold the report, then when the player lands catch it up to the
    // room's expected place and anchor there, so the stall is never reported as a backwards jump.
    let resume = ui(|u| {
        let snap = &u.snapshot;
        if snap.role != "host" || snap.state != "joined" { u.host_waiting = false; return None; }
        let Some(p) = s.play.as_ref() else { u.host_waiting = false; return None; };
        if waiting(p) { u.host_waiting = true; return None; }
        if !u.host_waiting { return None; }
        u.host_waiting = false;
        let v = snap.view.as_ref()?;
        let room = v.playback.media.as_ref()?;
        if item_live(&p.item) && !v.sharing.on { return None; }
        if !same_playing(&p.item, p.duration, room) { return None; }
        let anchor = u.anchor.filter(|a| a.seq == v.playback.seq)?;
        let expected = anchor.expected(now).max(0);
        let own_dur = if p.duration > 0.0 { (p.duration * 1000.0) as i64 } else { 0 };
        let target = sync_target_ms(expected, room.runtime_ms, own_dur);
        let now_ms = (p.time() * 1000.0) as i64;
        let seek = room.kind != "live" && (now_ms - target).abs() > JUMP_MS;
        Some((seek, target))
    });
    if let Some((seek, target)) = resume {
        if seek {
            let playing = s.play.as_ref().is_some_and(|p| p.playing());
            let seq = ui(|u| u.snapshot.view.as_ref().map_or(0, |v| v.playback.seq));
            {
                let _following = Following::new();
                s.seek_to(target as f64 / 1000.0);
            }
            ui(|u| u.anchor = Some(Anchor { seq, at_ms: target, playing, at: now }));
            return;
        }
    }
    let send = ui(|u| {
        let snap = &u.snapshot;
        if snap.role != "host" || snap.state != "joined" { return None; }
        let v = snap.view.as_ref()?;
        let p = s.play.as_ref()?;
        if u.report_in_flight { return None; }
        if waiting(p) { return None; }
        let playing = p.playing();
        let at = (p.time() * 1000.0).max(0.0) as i64;
        let old = &v.playback;
        let new_title = old.media.as_ref().is_none_or(|m| !media_matches(&p.item, p.duration, m));
        let toggled = old.media.is_some() && old.playing != playing;
        // Live is only kept in step when the host sends their stream; a channel change is still shared.
        if item_live(&p.item) && !v.sharing.on && !new_title { return None; }
        let anchor = u.anchor;
        let expected = anchor.filter(|a| a.seq == old.seq).map_or(old.at_ms, |a| a.expected(now));
        let jumped = old.media.is_some() && !item_live(&p.item) && (at - expected).abs() > JUMP_MS;
        if !(new_title || toggled || jumped) { return None; }
        let seq = old.seq;
        u.report_in_flight = true;
        u.anchor = Some(Anchor { seq, at_ms: at, playing, at: now });
        let media = media_of(&p.item, p.duration);
        if new_title || toggled {
            Some(("/api/room/play", json!({ "media": media, "playing": playing, "atMs": at })))
        } else {
            Some(("/api/room/jump", json!({ "atMs": at, "media": media })))
        }
    });
    if let Some((path, body)) = send { post(s, path, body, report_reply); }
}

/// Clears the in-flight mark before taking the host report's answer.
fn report_reply(s: &mut State, r: Result<Value, String>) {
    ui(|u| u.report_in_flight = false);
    apply_reply(s, r);
}

fn expire(s: &mut State, now: f64) -> bool {
    ui(|u| {
        let (had_toast, had_reaction, had_copied) = (u.toast.is_some(), u.reaction.is_some(), u.copied_at.is_some());
        if u.toast.as_ref().is_some_and(|t| t.until <= now) { u.toast = None; }
        if u.reaction_at.is_some_and(|at| now - at >= 4.0) { u.reaction = None; u.reaction_at = None; }
        if u.copied_at.is_some_and(|at| now - at >= 2.0) { u.copied_at = None; }
        had_toast != u.toast.is_some() || had_reaction != u.reaction.is_some() || had_copied != u.copied_at.is_some()
    })
}

/// Where the room is on this device's timeline at the moment of the snapshot plus `elapsed_ms`: core's measured
/// `sync` when it has one (projected forward while the room plays), else the host's last word (exact while paused,
/// and the best place to start a newly opened copy before the first round trip lands).
fn room_place(snap: &Snapshot, elapsed_ms: i64) -> i64 {
    if let Some(sync) = &snap.sync {
        let at = if sync.playing { sync.at_ms.saturating_add(elapsed_ms.max(0)) } else { sync.at_ms };
        return at.max(0);
    }
    snap.view.as_ref().map_or(0, |v| v.playback.at_ms.max(0))
}

pub(crate) fn tmdb_of(media: &Media) -> Option<i64> {
    media.ids.iter().find(|(k, _)| k.as_str() == "tmdb").and_then(|(_, v)| v.parse::<i64>().ok()).filter(|id| *id > 0)
}

/// The best of a title's own copies from core's local sources answer: the recommended row, never a torrent or add-on.
fn pick_movie_source(v: &Value) -> Option<String> {
    let rows = v["sources"].as_array()?;
    let good = |r: &Value| !matches!(r["origin"].as_str(), Some("torrent" | "addon")) && r["key"].as_str().is_some_and(|k| !k.trim().is_empty());
    rows.iter().find(|r| r["recommended"] == true && good(r))
        .or_else(|| rows.iter().find(|r| good(r)))
        .and_then(|r| r["key"].as_str().map(str::trim).filter(|k| !k.is_empty()).map(str::to_string))
}

/// The recommended own copy of one episode from /api/show-sources (which is read from cached lists only).
fn pick_episode_source(v: &Value, media: &Media) -> Option<String> {
    let (season, episode) = (media.season?, media.episode?);
    let seasons = v["seasons"].as_array()?;
    let season = seasons.iter().find(|s| s["season"].as_i64() == Some(i64::from(season)))?;
    let ep = season["episodes"].as_array()?.iter().find(|e| e["episode"].as_i64() == Some(i64::from(episode)))?;
    ep["default"]["key"].as_str().map(str::trim).filter(|k| !k.is_empty()).map(str::to_string)
}

/// What plays here as another device is told of it: with the title's number also where the copy is a file of one's own.
pub(crate) fn sent_as(item: &Playing, duration: f64) -> Media {
    let mut media = media_of(item, duration);
    if tmdb_of(&media).is_none() { media.ids.extend(item.tmdb.map(|id| ("tmdb".to_string(), id.to_string()))); }
    media
}

/// Says what a copy is of, so its episodes, its other sources and what follows are known.
pub(crate) fn named(item: &mut Playing, media: &Media) {
    let episode = media.kind == "episode";
    (item.tmdb, item.show) = (item.tmdb.or(tmdb_of(media)), episode);
    if episode { (item.season, item.episode) = (media.season.map(i64::from), media.episode.map(i64::from)); }
}

/// The copy of a title that plays on this device: `key` itself when it does, else the best there is here.
pub(crate) fn copy_here(s: &mut State, key: Option<String>, media: Media, done: impl FnOnce(&mut State, Option<String>) + Send + 'static) {
    let best = move |s: &mut State, ready: Option<String>| {
        if ready.is_some() { return done(s, ready); }
        let Some(tmdb) = tmdb_of(&media) else { return done(s, None) };
        let path = if media.kind == "episode" { format!("/api/show-sources/{tmdb}") } else { format!("/api/sources/movie/{tmdb}") };
        get_json(s, path, move |s, r| {
            let key = r.ok().and_then(|v| if media.kind == "episode" { pick_episode_source(&v, &media) } else { pick_movie_source(&v) });
            done(s, key);
        });
    };
    let Some(key) = key.filter(|k| !k.is_empty()) else { return best(s, None) };
    let body = json!({ "key": key }).to_string();
    crate::net::post_then(&s.handle, "/api/devices/resolve", body, move |s, r, _| {
        best(s, Some(key).filter(|_| r.is_ok_and(|v| v["ready"] == true)));
    });
}

/// Plays a copy found by [`copy_here`], from `at_ms`, and lines up what follows it.
pub(crate) fn play_copy(s: &mut State, media: &Media, key: &str, at_ms: i64) {
    let mut item = room_item(media, key);
    item.start = Some(at_ms.max(0));
    s.play(item, Vec::new());
    s.queue_what_follows();
}

/// What a title sent here by another device plays: the same copy, or this device's best of it, where it was there. Without
/// one its page opens, which says where it can be had.
pub(crate) fn play_title(s: &mut State, key: Option<String>, media: Media, at_ms: i64) {
    copy_here(s, key, media.clone(), move |s, found| {
        if let Some(key) = found { return play_copy(s, &media, &key, at_ms); }
        let Some(tmdb) = tmdb_of(&media) else { return };
        let show = media.kind == "episode";
        let card = crate::Card { key: format!("{}:{tmdb}", if show { "tv" } else { "movie" }), title: media.title.clone(), tmdb: Some(tmdb), show, ..Default::default() };
        s.handle.clone().update(move |s, tx| s.open_card(card, tx));
    });
}

fn room_item(media: &Media, key: &str) -> Playing {
    let episode = media.kind == "episode";
    Playing {
        media_key: key.to_string(),
        title: media.title.clone(),
        tmdb: tmdb_of(media),
        show: episode,
        season: if episode { media.season.map(i64::from) } else { None },
        episode: if episode { media.episode.map(i64::from) } else { None },
        ..Default::default()
    }
}

fn live_item(media: &Media, key: &str, channel: &str) -> Playing {
    let title = if media.title.trim().is_empty() { channel.to_string() } else { media.title.clone() };
    Playing {
        media_key: format!("live|{key}"),
        title,
        subtitle: (!channel.is_empty()).then(|| channel.to_string()),
        ..Default::default()
    }
}

enum LivePick { Channel { key: String, name: String }, Game { id: String } }

fn game_matches(g: &Value, media: &Media) -> bool {
    let id = g["id"].as_str().unwrap_or("");
    let wanted = media.channel.as_deref().and_then(|c| c.strip_prefix("game:")).unwrap_or("");
    (!wanted.is_empty() && id == wanted)
        || (!media.title.trim().is_empty() && g["title"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(media.title.trim())))
}

fn channel_matches(c: &Value, media: &Media) -> bool {
    let name = c["name"].as_str().unwrap_or("");
    let channel = media.channel.as_deref().filter(|c| !c.starts_with("live|") && !c.starts_with("game:")).unwrap_or("");
    let on = c["on"].as_array().is_some_and(|all| all.iter().any(|p| p.get(2).and_then(Value::as_str)
        .is_some_and(|t| !media.title.trim().is_empty() && t.eq_ignore_ascii_case(media.title.trim()))));
    (!name.is_empty() && name.eq_ignore_ascii_case(media.title.trim()))
        || (!channel.is_empty() && channel.eq_ignore_ascii_case(name))
        || on
}

/// The best own live match from /api/search/all: an exact game first, then a channel by name or programme.
fn pick_live(v: &Value, media: &Media) -> Option<LivePick> {
    if let Some(g) = v["games"].as_array().and_then(|all| all.iter().find(|g| game_matches(g, media))) {
        if let Some(id) = g["id"].as_str().filter(|id| !id.is_empty()) {
            return Some(LivePick::Game { id: id.to_string() });
        }
    }
    let channels = v["channels"].as_array()?;
    let card = channels.iter().find(|c| channel_matches(c, media)).or_else(|| (channels.len() == 1).then(|| &channels[0]))?;
    let name = card["name"].as_str().unwrap_or(media.title.trim()).to_string();
    let key = card["keys"].as_array()?.iter().find_map(|k| k.as_str().filter(|k| !k.is_empty()))?.to_string();
    Some(LivePick::Channel { key, name })
}

fn first_copy(w: &Value) -> Option<&str> {
    w["copies"].as_array()?.iter().find_map(|k| k.as_str().filter(|k| !k.is_empty()))
}

/// A game's own stream key from /api/live/on's listings, preferring the game's id and a way that is on now.
fn pick_game_key(v: &Value, id: &str, title: &str) -> Option<String> {
    let listings = v["listings"].as_array()?;
    let listing = listings.iter().find(|l| l["id"].as_str() == Some(id))
        .or_else(|| listings.iter().find(|l| l["finished"] != true && l["title"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(title.trim()))))?;
    let ways = listing["ways"].as_array()?;
    let key = ways.iter().filter(|w| w["when"] == "now").find_map(first_copy)
        .or_else(|| ways.iter().filter(|w| w["when"] != "replay").find_map(first_copy))
        .or_else(|| ways.iter().find_map(first_copy))?;
    Some(key.to_string())
}

fn source_still(s: &State, media: &Media, turn: u64) -> bool {
    ui(|u| u.source_gen == turn && u.lookup_for.as_ref() == Some(media) && u.snapshot.open && !u.made_up)
}

/// Takes the answer to a room title lookup: plays the own copy at the room's place, or remembers no copy was found
/// and tells the guest to stay or leave. Anything for an older room or title is dropped.
fn finish_source(s: &mut State, media: Media, turn: u64, item: Option<Playing>) {
    if !source_still(s, &media, turn) { return; }
    if with_snapshot(|snap| snapshot_media(snap) != Some(&media)) { return; }
    ui(|u| u.lookup_for = None);
    let Some(mut item) = item else {
        ui(|u| u.missing_for = Some(media));
        maybe_host_stream(s);
        return;
    };
    ui(|u| u.missing_for = None);
    let live = item.media_key.starts_with("live|");
    let place = if live { 0 } else {
        let elapsed = ((room_now(s) - ui(|u| u.snap_at)).max(0.0) * 1000.0) as i64;
        with_snapshot(|snap| room_place(snap, elapsed))
    };
    item.start = if live { None } else { Some(place) };
    s.play(item, Vec::new());
    // `Play` leaves a start under five seconds out to the player's first picture; a paused late joiner at 0:03 still
    // belongs at 0:03, so move there now without reporting it as this person's seek.
    if !live && place > 0 && place <= 5_000 {
        let _following = Following::new();
        s.seek_to(place as f64 / 1000.0);
    }
}

/// Failed source ask: wait before trying again rather than marking the title missing for the whole room.
fn source_failed(s: &mut State, media: &Media, turn: u64) {
    if !source_still(s, media, turn) { return; }
    let retry = room_now(s) + 5.0;
    ui(|u| {
        u.lookup_for = None;
        u.source_after = retry;
    });
}

fn ask_live_game(s: &State, media: Media, turn: u64, id: String) {
    get_json(s, "/api/live/on".into(), move |s, r| {
        let picked = match r {
            Ok(v) => Some(pick_game_key(&v, &id, &media.title).map(|key| live_item(&media, &key, ""))),
            Err(_) => None,
        };
        match picked {
            Some(item) => finish_source(s, media, turn, item),
            None => source_failed(s, &media, turn),
        }
    });
}

fn ask_source(s: &mut State, media: Media, turn: u64) {
    let kind = media.kind.clone();
    match kind.as_str() {
        "movie" => match tmdb_of(&media) {
            Some(tmdb) => {
                get_json(s, format!("/api/sources/movie/{tmdb}"), move |s, r| match r {
                    Ok(v) => {
                        let item = pick_movie_source(&v).map(|key| room_item(&media, &key));
                        finish_source(s, media, turn, item);
                    }
                    Err(_) => source_failed(s, &media, turn),
                });
            }
            None => finish_source(s, media, turn, None),
        },
        "episode" => match (tmdb_of(&media), media.season, media.episode) {
            (Some(tmdb), Some(_), Some(_)) => {
                get_json(s, format!("/api/show-sources/{tmdb}"), move |s, r| match r {
                    Ok(v) => {
                        let item = pick_episode_source(&v, &media).map(|key| room_item(&media, &key));
                        finish_source(s, media, turn, item);
                    }
                    Err(_) => source_failed(s, &media, turn),
                });
            }
            _ => finish_source(s, media, turn, None),
        },
        "live" => {
            // A channel is found by its name (the room's channel field when it is a name); a game by its title.
            let channel = media.channel.as_deref().map(str::trim)
                .filter(|c| !c.is_empty() && !c.starts_with("live|") && !c.starts_with("game:"));
            let query = channel.or_else(|| Some(media.title.trim()).filter(|t| !t.is_empty()))
                .or_else(|| media.channel.as_deref().map(str::trim).filter(|c| !c.is_empty())).unwrap_or("");
            if query.is_empty() {
                finish_source(s, media, turn, None);
                return;
            }
            get_json(s, format!("/api/search/all?q={}", crate::enc(query)), move |s, r| {
                if !source_still(s, &media, turn) { return; }
                let pick = match r {
                    Ok(v) => Some(pick_live(&v, &media)),
                    Err(_) => None,
                };
                match pick {
                    Some(Some(LivePick::Channel { key, name })) => {
                        let item = live_item(&media, &key, &name);
                        finish_source(s, media, turn, Some(item));
                    }
                    Some(Some(LivePick::Game { id })) => ask_live_game(s, media, turn, id),
                    Some(None) => finish_source(s, media, turn, None),
                    None => source_failed(s, &media, turn),
                }
            });
        }
        _ => finish_source(s, media, turn, None),
    }
}

/// Whether this build has a player that opens the room's stream address: the browser has only the server's routes.
pub(crate) fn host_stream_playable() -> bool {
    #[cfg(test)]
    if let Some(playable) = HOST_STREAM_PLAYABLE.with(|c| c.get()) { return playable; }
    cfg!(engine)
}

/// A test's answer to `host_stream_playable`, put back when dropped.
#[cfg(test)]
pub(crate) struct HostStreamPlayable(Option<bool>);

#[cfg(test)]
impl HostStreamPlayable {
    pub(crate) fn set(playable: bool) -> Self {
        HostStreamPlayable(HOST_STREAM_PLAYABLE.with(|c| c.replace(Some(playable))))
    }
}

#[cfg(test)]
impl Drop for HostStreamPlayable {
    fn drop(&mut self) { HOST_STREAM_PLAYABLE.with(|c| c.set(self.0)); }
}

#[cfg(test)]
thread_local! { static HOST_STREAM_PLAYABLE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) }; }

/// The item a guest plays from the host's stream: ordinary address, marked as the room's, never saved as a file.
fn host_stream_item(media: &Media, stream: &RoomMedia, place_ms: i64) -> Playing {
    let episode = media.kind == "episode";
    Playing {
        media_key: format!("room|{}|{}", stream.generation, stream.item),
        room_media: Some(stream.url.clone()),
        url: stream.url.clone(),
        title: media.title.clone(),
        tmdb: tmdb_of(media),
        show: episode,
        season: if episode { media.season.map(i64::from) } else { None },
        episode: if episode { media.episode.map(i64::from) } else { None },
        start: if stream.live { None } else { Some(place_ms.max(0)) },
        ..Default::default()
    }
}

fn current_stream(snap: &Snapshot) -> Option<&RoomMedia> {
    let v = snap.view.as_ref()?;
    let room = v.playback.media.as_ref()?;
    let stream = snap.media.as_ref()?;
    (v.sharing.on && !stream.url.is_empty() && v.sharing.generation == stream.generation && v.sharing.item.as_deref() == Some(stream.item.as_str())
        && stream.live == (room.kind == "live") && stream.item == media_ident(room)).then_some(stream)
}

fn playing_stream(item: &Playing, snap: &Snapshot) -> bool {
    let Some((generation, identity)) = room_reference(item) else { return false; };
    current_stream(snap).is_some_and(|m| m.generation == generation && m.item == identity && item.room_media.as_deref() == Some(m.url.as_str()))
}

/// Starts playing the host's stream when sending is on and this guest has no copy of the room's item.
fn maybe_host_stream(s: &mut State) {
    if !host_stream_playable() { return; }
    let start = ui(|u| {
        let snap = &u.snapshot;
        if u.made_up || !snap.open || snap.role != "guest" || snap.state != "joined" { return None; }
        let v = snap.view.as_ref()?;
        if !v.sharing.on { return None; }
        let room = v.playback.media.as_ref()?;
        let stream = current_stream(snap)?;
        if s.play.as_ref().is_some_and(|p| playing_stream(&p.item, snap)) { return None; }
        // Keep a copy of one's own; play the host's once looking for one found none or failed.
        let own = s.play.as_ref().is_some_and(|p| p.item.room_media.is_none() && same_playing(&p.item, p.duration, room));
        if own { return None; }
        if u.lookup_for.as_ref() == Some(room) && u.missing_for.as_ref() != Some(room) { return None; }
        if s.play.is_some() && u.missing_for.as_ref() != Some(room) { return None; }
        let live = stream.live;
        let place = if live { 0 } else { room_place(snap, ((room_now(s) - u.snap_at).max(0.0) * 1000.0) as i64) };
        Some((host_stream_item(room, stream, place), live))
    });
    if let Some((item, live)) = start {
        let place = item.start.unwrap_or(0);
        s.play(item, Vec::new());
        if !live && place > 0 && place <= 5_000 {
            let _following = Following::new();
            s.seek_to(place as f64 / 1000.0);
        }
    }
}

/// A guest choosing the host's stream even though it has a copy of its own.
pub(crate) fn watch_host_stream(s: &mut State) {
    if !host_stream_playable() || ui(|u| u.made_up) { return; }
    let item = ui(|u| {
        let snap = &u.snapshot;
        if !snap.open || snap.role != "guest" || snap.state != "joined" { return None; }
        let v = snap.view.as_ref()?;
        let room = v.playback.media.as_ref()?;
        let stream = current_stream(snap)?;
        let live = stream.live;
        let place = if live { 0 } else { room_place(snap, ((room_now(s) - u.snap_at).max(0.0) * 1000.0) as i64) };
        Some((host_stream_item(room, stream, place), live))
    });
    if let Some((item, live)) = item {
        // An answer about an own copy mustn't replace the stream the guest chose meanwhile.
        ui(|u| {
            u.source_gen = u.source_gen.wrapping_add(1);
            u.lookup_for = None;
            u.guest_hold = None;
        });
        let place = item.start.unwrap_or(0);
        s.play(item, Vec::new());
        if !live && place > 0 && place <= 5_000 {
            let _following = Following::new();
            s.seek_to(place as f64 / 1000.0);
        }
    }
}

/// Whether this guest's player is on the host's stream and it still belongs to the room as it is now.
fn room_stream_ended(s: &State) -> bool {
    let Some(p) = s.play.as_ref().filter(|p| p.item.room_media.is_some()) else { return false; };
    ui(|u| {
        let snap = &u.snapshot;
        if u.made_up || !snap.open || snap.role != "guest" || snap.state != "joined" { return true; }
        !playing_stream(&p.item, snap)
    })
}

/// The identity core uses for a room item, without a URL or path.
fn media_ident(m: &Media) -> String {
    let mut ids: Vec<(&str, &str)> = m.ids.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    ids.sort_unstable();
    let ids = ids.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",");
    let kind = match m.kind.as_str() { "movie" => "Movie", "episode" => "Episode", "live" => "Live", _ => "" };
    format!("{kind}|{ids}|{}|{}|{}", m.season.map(|n| n.to_string()).unwrap_or_default(), m.episode.map(|n| n.to_string()).unwrap_or_default(), m.channel.as_deref().unwrap_or(""))
}

/// A guest with nothing playing, or something else: opens the best copy of the room's title from their own sources
/// at the room's place, once per title. A title not found is remembered for the message, not retried in a loop.
fn open_room_title(s: &mut State, now: f64) {
    let start = ui(|u| {
        if u.made_up || !u.snapshot.open { return None; }
        let snap = &u.snapshot;
        if !(snap.open && snap.role == "guest" && snap.state == "joined") { return None; }
        let media = snapshot_media(snap)?;
        if s.play.as_ref().is_some_and(|p| same_playing(&p.item, p.duration, media)) { return None; }
        if u.lookup_for.as_ref() == Some(media) || u.missing_for.as_ref() == Some(media) || now < u.source_after { return None; }
        let media = media.clone();
        u.source_gen = u.source_gen.wrapping_add(1);
        u.lookup_for = Some(media.clone());
        u.missing_for = None;
        Some((u.source_gen, media))
    });
    if let Some((turn, media)) = start { ask_source(s, media, turn); }
}

/// Tells core when this guest's own player is buffering, so the room's target holds as `Follower::step`'s waiting
/// does. Only the change is sent, and nothing while no room is open.
fn report_waiting(s: &State) {
    let on = s.play.as_ref().is_some_and(waiting);
    let send = ui(|u| {
        let snap = &u.snapshot;
        if snap.role != "guest" || snap.state != "joined" || !snap.open { return false; }
        let resend = std::mem::take(&mut u.waiting_resend);
        if !resend && u.waiting_sent == Some(on) { return false; }
        if !resend && u.waiting_sent.is_none() && !on { u.waiting_sent = Some(false); return false; }
        u.waiting_sent = Some(on);
        !u.made_up
    });
    if send { post(s, "/api/room/waiting", json!({ "on": on }), apply_reply); }
}

/// Takes one long-poll answer: a new snapshot is adopted and the next ask goes out at once; a failed ask backs
/// off briefly instead of spinning on the error.
fn poll_reply(s: &mut State, turn: u64, r: Result<Snapshot, String>) {
    if ui(|u| u.poll_gen != turn) { return; }
    ui(|u| u.polling = false);
    match r {
        Ok(snap) => {
            adopt(s, snap);
            ui(|u| u.next_poll = 0.0);
        }
        Err(why) => {
            let retry = room_now(s) + 2.0;
            ui(|u| {
                u.next_poll = retry;
                u.notice = Some(room_failure(&why));
            });
        }
    }
}

/// Called from the app's poll. A room open asks core once, long-polling `?since=` for the next change; it asks
/// nothing with no room open, and the join/start sheet itself asks nothing until a button is pressed.
pub(crate) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let _at = AtNow::new(now);
    let mut changed = expire(s, now);
    let (made_up_now, open, due, turn, since) = ui(|u| {
        let active = u.snapshot.open || (u.made_up && u.snapshot.view.is_some());
        if u.made_up || !active {
            return (u.made_up, false, false, 0, 0);
        }
        let due = !u.polling && now >= u.next_poll;
        if due {
            u.polling = true;
            u.poll_gen = u.poll_gen.wrapping_add(1);
        }
        (false, u.snapshot.open, due, u.poll_gen, u.snapshot.rev)
    });
    if made_up_now { return changed; }
    if open {
        if room_stream_ended(s) {
            // A new grant needs a new player, even for the same film. Only replace a player on the host's stream.
            watch_host_stream(s);
            if room_stream_ended(s) { s.stop_playing(tx); }
            changed = true;
        }
        changed |= follow_host(s, now);
        changed |= follow_guest(s);
        open_room_title(s, now);
        maybe_host_stream(s);
        tell_has(s);
        report_host(s, now);
        report_waiting(s);
        if due {
            get(s, format!("/api/room?since={since}"), move |s, r| poll_reply(s, turn, r));
        }
        // While a long poll is out the answer wakes the app through `handle.update`; a player open still needs a
        // local tick to follow, and a backed-off ask (poll or source) needs a wake for when it is due.
        let wait = ui(|u| {
            let mut wait: Option<u64> = None;
            if u.polling {
                if s.play.is_some() { wait = Some(250); }
            } else {
                let left = ((u.next_poll - now).max(0.0) * 1000.0).ceil();
                wait = Some(left.max(1.0).clamp(1.0, 60_000.0) as u64);
            }
            if u.lookup_for.is_none() && u.source_after > now {
                let left = ((u.source_after - now) * 1000.0).ceil().max(1.0).min(60_000.0) as u64;
                wait = Some(wait.map_or(left, |w| w.min(left)));
            }
            wait
        });
        if let Some(ms) = wait { tx.wake_after(std::time::Duration::from_millis(ms)); }
    }
    changed
}

/// Sends what this device's player is doing after a person pressed play, pause or seek in the player itself, so
/// the host's timeline hears it at once instead of on the next poll. The host's own player is reported by poll's
/// report_host, one at a time; a guest's stays where they put it until the host answers.
pub(crate) fn player_action(s: &mut State, playing: bool, at_ms: i64, tx: &mut Tx) {
    let live = s.play.as_ref().is_some_and(|p| item_live(&p.item));
    let act = ui(|u| -> Option<Result<bool, String>> {
        if u.made_up || u.following { return None; }
        let snap = &u.snapshot;
        // A live player is only kept in step when the host sends their stream.
        if live && !snap.view.as_ref().is_some_and(|v| v.sharing.on) { return None; }
        if !(snap.open && snap.state == "joined" && snap.role == "guest") { return None; }
        if !may_control(snap) {
            let name = snap.view.as_ref().map_or_else(|| "the host".into(), host_name);
            return Some(Err(name));
        }
        let seq = snap.view.as_ref().map_or(0, |v| v.playback.seq);
        let switch = snap.view.as_ref().is_some_and(|v| v.playback.playing != playing);
        let refusal = snap.refusal.clone();
        u.guest_hold = Some((seq, refusal));
        Some(Ok(switch))
    });
    match act {
        Some(Ok(true)) => post(s, "/api/room/play", json!({ "playing": playing }), apply_reply),
        Some(Ok(false)) => post(s, "/api/room/jump", json!({ "atMs": at_ms.max(0) }), apply_reply),
        Some(Err(name)) => fault(s, format!("Only {name} can control")),
        None => {}
    }
    let _ = tx;
}

/// The person moved this device's player to `at` seconds: tell an open room at once. A host's own move is told
/// by poll's report_host; a seek the room itself asked for is not echoed back.
pub(crate) fn player_seek(s: &mut State, at: f64) {
    if ui(|u| u.following || u.made_up) { return; }
    let Some(playing) = s.play.as_ref().filter(|p| !p.is_live()).map(|p| p.playing()) else { return; };
    let mut tx = Tx::default();
    player_action(s, playing, (at.max(0.0) * 1000.0) as i64, &mut tx);
}

/// The person pressed play or pause in this device's player: tell an open room at once.
pub(crate) fn player_moved(s: &mut State) {
    if ui(|u| u.following || u.made_up) { return; }
    let (playing, at_ms) = {
        let Some(p) = s.play.as_ref() else { return; };
        (p.playing(), (p.time().max(0.0) * 1000.0) as i64)
    };
    let mut tx = Tx::default();
    player_action(s, playing, at_ms, &mut tx);
}

/// The player or the app is closing: end or leave any open room so no connection, seat or panel outlives it.
pub(crate) fn close_for_exit(s: &mut State, tx: &mut Tx) {
    if ui(|u| u.snapshot.open || (u.made_up && u.open)) { leave_room(s, tx); }
}

/// How long core's leave request may take and how long this app waits for it on Android: Activity destruction skips
/// Rune's quit cleanup, so `on_quit` gives core a shorter budget that fits inside the time the system allows.
#[cfg(all(not(target_arch = "wasm32"), target_os = "android"))]
const QUIT_BUDGET_MS: u64 = 1_200;
#[cfg(all(not(target_arch = "wasm32"), target_os = "android"))]
const QUIT_WAIT: std::time::Duration = std::time::Duration::from_millis(2_000);
/// Desktop: Rune holds an ordinary quit open through `on_quit_cleanup`, so the leave may take longer.
#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
const QUIT_BUDGET_MS: u64 = 30_000;
#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
const QUIT_WAIT: std::time::Duration = std::time::Duration::from_secs(33);
/// Desktop OS session end (logout, restart, shutdown): Rune skips `on_quit_cleanup`, so `on_quit` sends the leave itself
/// and must fit inside the brief wait the system gives it.
#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
const SESSION_END_BUDGET_MS: u64 = 1_500;
#[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
const SESSION_END_WAIT: std::time::Duration = std::time::Duration::from_millis(2_500);
/// How long Rune's quit cleanup waits for the leave request before exiting regardless.
pub(crate) const QUIT_CLEANUP_WAIT: std::time::Duration = std::time::Duration::from_secs(35);

/// Sends one local core request and waits for its answer, bounded, so the app can finish a room end before it exits.
/// The app can't rely on `on_quit_cleanup` here: Rune skips it on Android and for a desktop session end.
#[cfg(not(target_arch = "wasm32"))]
fn post_bounded(target: &str, body: &str, waiting: std::time::Duration) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(waiting)).build().into();
    match agent.post(target).header("Content-Type", "text/plain").send(body.as_bytes()) {
        Ok(mut r) => r.body_mut().read_to_vec().is_ok(),
        Err(_) => false,
    }
}

/// Forgets the room state and returns the bounded leave address core should answer, or None when no real room is
/// open. Core's leave gives up inside the given budget, so the answer or its pending failure is known before quitting.
#[cfg(not(target_arch = "wasm32"))]
fn leave_target_for_quit(s: &mut State, budget_ms: u64) -> Option<String> {
    if ui(|u| u.made_up) {
        if ui(|u| u.open || u.snapshot.open) { reset(); close_panel(s); }
        return None;
    }
    if !ui(|u| u.snapshot.open) { return None; }
    invalidate_poll();
    let target = format!("{}?wait_ms={budget_ms}", crate::net::url("/api/room/leave"));
    reset();
    if let Some(p) = &mut s.play { p.tv_controls_hidden = false; }
    Some(target)
}

/// Leaves with a budget core can finish, waiting a bounded time for core's answer, so the process can't exit before
/// the leave reaches core and its room code is forgotten.
#[cfg(not(target_arch = "wasm32"))]
fn leave_blocking(s: &mut State, budget_ms: u64, waiting: std::time::Duration) {
    let Some(target) = leave_target_for_quit(s, budget_ms) else { return; };
    let _ = post_bounded(&target, "{}", waiting);
}

/// The app is quitting on Android: end or leave the room in one bounded request that finishes before the process can
/// disappear. Rune skips `on_quit_cleanup` when Android destroys the last activity, so `on_quit` calls this itself.
#[cfg(all(target_os = "android", not(target_arch = "wasm32")))]
pub(crate) fn close_for_quit(s: &mut State) {
    leave_blocking(s, QUIT_BUDGET_MS, QUIT_WAIT);
}

/// Desktop OS session end (logout, restart, shutdown): Rune skips `on_quit_cleanup` for `QuitReason::SessionEnd`, so
/// `on_quit` leaves here in one short bounded request before the system ends the process.
#[cfg(all(not(target_os = "android"), not(target_arch = "wasm32")))]
pub(crate) fn close_for_session_end(s: &mut State) {
    leave_blocking(s, SESSION_END_BUDGET_MS, SESSION_END_WAIT);
}

/// Rune's bounded quit cleanup: sends the leave on a worker and finishes the token only once core answered or its
/// budget ran out. Desktop's event loop stays alive until then, so the DELETE is not cut off by process exit.
pub(crate) fn quit_cleanup(s: &mut State, cleanup: rune::QuitCleanup, _tx: &mut Tx) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Some(target) = leave_target_for_quit(s, QUIT_BUDGET_MS) else { cleanup.finish(); return; };
        std::thread::spawn(move || {
            let _ = post_bounded(&target, "{}", QUIT_WAIT);
            cleanup.finish();
        });
    }
    #[cfg(target_arch = "wasm32")]
    { let _ = (s, cleanup); }
}

/// The code in a room link (`https://zedtv.jask-aran.com/r/CODE`), or None for any other address.
pub(crate) fn link_code(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case("zedtv.jask-aran.com") { return None; }
    let tail = path.split(['?', '#']).next().unwrap_or("");
    let code = join_code_clean(tail.strip_prefix("r/")?);
    (code.len() >= 6).then_some(code)
}

/// Opens the join form with the code from a room link filled in. The room, if one is open, is left alone.
pub(crate) fn accept_link(s: &mut State, code: &str, tx: &mut Tx) {
    let clean = join_code_clean(code);
    if clean.len() < 6 { return; }
    let in_room = ui(|u| u.snapshot.open && !u.made_up);
    if made_up(s) { reset(); }
    crate::ui::rooms::open_room(s, tx, "nav-devices");
    show_join(s, tx);
    s.room_code_edit = TextEdit::new(&clean);
    if in_room { fault(s, "Leave the room before joining another."); }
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
        sharing: Sharing { on: false, up_bps: SHARE_UP_BPS, fits: true, ticket: None, item: None, generation: 0 },
        seq: 7,
    };
    let chat = vec![
        Line { from: "h-sam".into(), name: "Sam".into(), text: "Ready when you are.".into(), at: 1 },
        Line { from: "g-ada".into(), name: "Ada".into(), text: "Paused it — snacks.".into(), at: 2 },
    ];
    let feed = vec![
        Event { name: "Sam".into(), what: "started Dune: Part Two".into(), reaction: false, after: i64::MIN },
        Event { name: "Ada".into(), what: "paused".into(), reaction: false, after: 1 },
        Event { name: "Sam".into(), what: react_emoji("laugh").into(), reaction: true, after: 2 },
    ];
    match what {
        "room:join" => {
            ui(|u| {
                u.made_up = true;
                u.open = true;
                u.join_form = true;
                u.snapshot = Snapshot::default();
            });
            s.room_code_edit = TextEdit::new("ABCD23");
        }
        "room:player" | "room:host" | "room:alone" => {
            let (hosting, alone) = (what != "room:player", what == "room:alone");
            let mut shared = shared;
            if alone { shared.members.truncate(1); }
            let chat = if alone { vec![] } else { chat };
            ui(|u| {
                u.feed = if alone { vec![] } else { feed };
                u.settings = what == "room:host";
                u.made_up = true;
                u.open = false;
                u.sample_own = (!hosting).then(|| Own::OtherVersion("Different version: the room's is 8 min longer. Time is nudged to match.".into()));
                u.snapshot = Snapshot {
                    open: true, ended: false, role: if hosting { "host" } else { "guest" }.into(), you: if hosting { "h-sam" } else { "g-ada" }.into(), code: "ABCD23".into(), state: "joined".into(),
                    view: Some(shared), knocks: vec![], chat, reaction: Some(Reaction { from: "h-sam".into(), name: "Sam".into(), what: "heart".into(), at: 3 }),
                    sync: Some(Sync { playing: false, at_ms: 723_000 }), refusal: None, error: None, rev: 9, media: None, share: None,
                };
                u.reaction = u.snapshot.reaction.clone();
                u.reaction_at = Some(s.clock);
                u.toast = Some(Toast { text: "Ada paused".into(), until: s.clock + 999.0 });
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
                    chat, reaction: None, sync: None, refusal: None, error: None, rev: 4, media: None, share: None,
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

    fn view_of(media: Media) -> View {
        View {
            id: "r".into(), title: media.title.clone(), code: "ABCD2345".into(),
            members: vec![
                Member { id: "h".into(), name: "Sam".into(), host: true, here: true, has: "own".into(), device: "pc".into() },
                Member { id: "g".into(), name: "Ada".into(), host: false, here: true, has: "own".into(), device: "phone".into() },
            ],
            playback: Playback { media: Some(media), playing: true, at_ms: 0, host_ms: 0, seq: 2, by: "h".into(), what: "played".into() },
            host_only: false, sharing: Sharing::default(), seq: 2,
        }
    }

    fn guest_snap(view: View, playing: bool, at_ms: i64) -> Snapshot {
        Snapshot {
            open: true, role: "guest".into(), you: "g".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1,
            view: Some(view), sync: Some(Sync { playing, at_ms }), ..Default::default()
        }
    }

    /// A room of three: the host and two guests, each playing their own copy.
    fn three_view(media: Media, playing: bool, at_ms: i64) -> View {
        View {
            id: "r".into(), title: media.title.clone(), code: "ABCD2345".into(),
            members: vec![
                Member { id: "h".into(), name: "Sam".into(), host: true, here: true, has: "own".into(), device: "pc".into() },
                Member { id: "g-ada".into(), name: "Ada".into(), host: false, here: true, has: "own".into(), device: "phone".into() },
                Member { id: "g-bea".into(), name: "Bea".into(), host: false, here: true, has: "none".into(), device: "tv".into() },
            ],
            playback: Playback { media: Some(media), playing, at_ms, host_ms: 0, seq: 2, by: "h".into(), what: "played".into() },
            host_only: false, sharing: Sharing::default(), seq: 2,
        }
    }

    fn joined_guest(view: View, you: &str, playing: bool, at_ms: i64, rev: u64) -> Snapshot {
        Snapshot {
            open: true, role: "guest".into(), you: you.into(), state: "joined".into(), code: "ABCD2345".into(), rev,
            view: Some(view), sync: Some(Sync { playing, at_ms }), ..Default::default()
        }
    }

    /// Plays an item on a player that has already loaded its first picture, as follow tests need.
    fn played(s: &mut State, item: Playing) {
        s.play(item, vec![]);
        if let Some(p) = s.play.as_mut() { p.opened = true; }
    }

    /// Answers the first recorded JSON GET whose path starts with `prefix`.
    fn answer_get(s: &mut State, prefix: &str, value: Result<Value, String>) -> String {
        answer_room_get(s, prefix, value)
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
        rt.update(|s, tx| { s.room_code_edit = TextEdit::new("abcd2345"); join_room(s, tx); });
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
        adopt(&mut s, Snapshot { open: true, role: "guest".into(), state: "joined".into(), rev: 4, ..Default::default() });
        let _ = poll(&mut s, 3.0, &mut tx);
        assert_eq!(sent_log().first().map(|x| x.0.as_str()), Some("/api/room?since=4"));
        // A second tick while that long poll is out does not ask again.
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
    #[cfg(engine)]
    struct TimedVideo { surface: rune::NativeSurface, at: std::sync::Arc<std::sync::atomic::AtomicU64> }
    #[cfg(engine)]
    impl crate::backend::Backend for TimedVideo {
        fn duration(&self) -> f64 { 7200.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn surface(&self) -> &rune::NativeSurface { &self.surface }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { true }
        fn time(&self) -> f64 { f64::from_bits(self.at.load(std::sync::atomic::Ordering::Relaxed)) }
        fn set_playing(&self, _: bool) {}
        fn seek(&self, at: f64) { self.at.store(at.to_bits(), std::sync::atomic::Ordering::Relaxed); }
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

    #[cfg(engine)]
    struct FakeVideo { surface: rune::NativeSurface, playing: std::sync::atomic::AtomicBool }
    #[cfg(engine)]
    impl crate::backend::Backend for FakeVideo {
        fn surface(&self) -> &rune::NativeSurface { &self.surface }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { false }
        fn playing(&self) -> bool { self.playing.load(std::sync::atomic::Ordering::Relaxed) }
        fn time(&self) -> f64 { 0.0 }
        fn duration(&self) -> f64 { 0.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, play: bool) { self.playing.store(play, std::sync::atomic::Ordering::Relaxed); }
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

    #[test]
    fn a_guest_command_is_applied_to_the_host_and_not_reported_back() {
        let mut s = state();
        let item = crate::Playing { media_key: "live|game|1".into(), title: "Final".into(), ..Default::default() };
        played(&mut s, item.clone());
        // A loaded engine playing at once, not a real mpv still opening, puts the host's own player in a known state.
        #[cfg(engine)]
        {
            s.play.as_mut().unwrap().video = Some(Box::new(FakeVideo {
                surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(true),
            }));
        }
        let media = media_of(&item, 0.0);
        let mut snap = Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 3,
            view: Some(view_of(media.clone())), ..Default::default()
        };
        let before = s.play.as_ref().unwrap().playing();
        assert!(before, "the host's player starts playing");
        let want = !before;
        if let Some(v) = &mut snap.view {
            v.sharing.on = true;
            v.playback = Playback { media: Some(media), playing: want, at_ms: 10_000, host_ms: 0, seq: 4, by: "g".into(), what: "paused".into() };
        }
        s.clock = 1.0;
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 100.0);
        clear_sent();
        let mut tx = Tx::default();
        assert!(poll(&mut s, 1.0, &mut tx), "the host's player is asked to follow the guest's pause");
        assert_eq!(s.play.as_ref().unwrap().playing(), want, "the host's own player follows the room");
        assert!(sent_log().is_empty(), "the guest's own command is not reported back over it");
        clear_sent();
        assert!(!poll(&mut s, 1.1, &mut tx), "the same guest sequence is applied only once");
        assert!(sent_log().is_empty());
    }

    #[test]
    fn the_host_follows_a_guest_seek_in_its_own_player() {
        let mut s = state();
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        s.play(item, vec![]);
        if let Some(p) = s.play.as_mut() {
            #[cfg(engine)]
            { p.video = None; }
            p.opened = true;
            p.duration = 3_600.0;
            p.offset = 1_200.0;
        }
        let media = media_of(&s.play.as_ref().unwrap().item, 3_600.0);
        let mut snap = Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 3,
            view: Some(view_of(media.clone())), ..Default::default()
        };
        if let Some(v) = &mut snap.view {
            v.playback = Playback { media: Some(media), playing: false, at_ms: 600_000, host_ms: 0, seq: 3, by: "g".into(), what: "jumped".into() };
        }
        s.clock = 1.0;
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 100.0);
        clear_sent();
        let mut tx = Tx::default();
        assert!(poll(&mut s, 1.0, &mut tx));
        assert_eq!(s.play.as_ref().unwrap().offset, 600.0, "the guest's seek moves the host's own player");
        assert!(sent_log().is_empty(), "and is not sent back as the host's jump");
    }

    #[test]
    fn the_host_still_reports_its_own_change_after_following_a_guest() {
        let mut s = state();
        let item = crate::Playing { media_key: "live|game|1".into(), title: "Final".into(), ..Default::default() };
        played(&mut s, item);
        #[cfg(engine)]
        {
            s.play.as_mut().unwrap().video = Some(Box::new(FakeVideo {
                surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(true),
            }));
        }
        let media = media_of(&s.play.as_ref().unwrap().item, 0.0);
        let want = !s.play.as_ref().unwrap().playing();
        let mut snap = Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 3,
            view: Some(view_of(media.clone())), ..Default::default()
        };
        if let Some(v) = &mut snap.view {
            v.sharing.on = true;
            v.playback = Playback { media: Some(media.clone()), playing: want, at_ms: 10_000, host_ms: 0, seq: 4, by: "g".into(), what: "paused".into() };
        }
        s.clock = 1.0;
        adopt(&mut s, snap.clone());
        ui(|u| u.next_poll = 100.0);
        let mut tx = Tx::default();
        assert!(poll(&mut s, 1.0, &mut tx), "the host follows the guest's pause");
        assert!(sent_log().is_empty(), "the guest's command is not echoed back");
        // The host now presses pause/play in their own player; the guest's sequence is still what the room shows.
        s.play.as_mut().unwrap().toggle();
        clear_sent();
        poll(&mut s, 1.1, &mut tx);
        let log = sent_log();
        assert!(
            log.iter().any(|(path, body)| path == "/api/room/play" && body.contains(&format!("\"playing\":{}", !want))),
            "the host's own change is reported: {log:?}"
        );
        let _ = snap;
    }

    #[test]
    fn the_host_reports_one_change_at_a_time() {
        let mut s = state();
        let item = crate::Playing { media_key: "movie|tmdb|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        played(&mut s, item);
        let other = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "2".into())], title: "Other".into(), ..Default::default() };
        let mut snap = Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 3,
            view: Some(view_of(other.clone())), ..Default::default()
        };
        if let Some(v) = &mut snap.view {
            v.playback = Playback { media: Some(other), playing: true, at_ms: 0, host_ms: 0, seq: 2, by: "h".into(), what: "played".into() };
        }
        s.clock = 1.0;
        adopt(&mut s, snap.clone());
        clear_sent();
        report_host(&mut s, 1.0);
        assert_eq!(sent_log().first().map(|x| x.0.as_str()), Some("/api/room/play"), "a player on another title is sent once");
        assert_eq!(sent_log().len(), 1);
        report_host(&mut s, 1.1);
        assert_eq!(sent_log().len(), 1, "no second report while the first is in flight");
        report_reply(&mut s, Ok(Value::Null));
        report_host(&mut s, 1.2);
        assert_eq!(sent_log().len(), 2, "after the answer lands a still-different player may report again");
    }

    #[test]
    fn the_host_expectation_stays_anchored_across_polls_for_one_playback_sequence() {
        let mut s = state();
        let mut snap = Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1,
            view: Some(View::default()), ..Default::default()
        };
        if let Some(v) = &mut snap.view {
            v.playback = Playback { media: Some(Media::default()), playing: true, at_ms: 1_000, host_ms: 0, seq: 2, by: "h".into(), what: "played".into() };
        }
        s.clock = 10.0;
        adopt(&mut s, snap.clone());
        s.clock = 12.0;
        snap.rev = 2;
        adopt(&mut s, snap.clone());
        let a = ui(|u| u.anchor).unwrap();
        assert_eq!(a.expected(15.0), 6_000, "five seconds after first seen, not three after the last poll");
        s.clock = 14.0;
        snap.rev = 3;
        if let Some(v) = &mut snap.view {
            v.playback.seq = 3;
            v.playback.at_ms = 500;
            v.playback.playing = false;
        }
        adopt(&mut s, snap);
        assert_eq!(ui(|u| u.anchor).unwrap().expected(20.0), 500, "a new sequence re-anchors");
    }

    /// A normally playing host reports nothing while the polls keep the same playback sequence; a real seek then
    /// reports once, not once per poll.
    #[test]
    fn a_steady_host_film_reports_nothing_until_the_host_seeks() {
        let mut s = state();
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        s.play(item, vec![]);
        #[cfg(engine)]
        let video_at = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1.0_f64.to_bits()));
        if let Some(p) = s.play.as_mut() {
            p.opened = true;
            p.duration = 3_600.0;
            p.error = None;
            #[cfg(engine)]
            { p.video = Some(Box::new(TimedVideo { surface: rune::NativeSurface::new(), at: video_at.clone() })); }
            #[cfg(not(engine))]
            {
                p.offset = 1.0;
                let player = rune::Player::url("about:blank");
                player.play();
                p.player = Some(player);
            }
        }
        let set_at = |s: &mut State, at: f64| {
            #[cfg(engine)]
            { let _ = s; video_at.store(at.to_bits(), std::sync::atomic::Ordering::Relaxed); }
            #[cfg(not(engine))]
            { if let Some(p) = s.play.as_mut() { p.offset = at; } }
        };
        let media = media_of(&s.play.as_ref().unwrap().item, 3_600.0);
        let mut view = view_of(media);
        let media = view.playback.media.clone();
        view.playback = Playback { media, playing: true, at_ms: 1_000, host_ms: 0, seq: 2, by: "h".into(), what: "played".into() };
        let mut snap = Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1,
            view: Some(view), ..Default::default()
        };
        s.clock = 10.0;
        adopt(&mut s, snap.clone());
        clear_sent();
        let mut tx = Tx::default();
        for (now, at) in [(10.0, 1.0), (11.6, 2.6), (13.3, 4.3)] {
            s.clock = now;
            set_at(&mut s, at);
            poll(&mut s, now, &mut tx);
            assert!(!sent_log().iter().any(|(p, _)| p == "/api/room/jump" || p == "/api/room/play"),
                "a steady host film reports nothing at {now}: {:?}", sent_log());
            snap.rev += 1;
            let _ = answer_snap(&mut s, "/api/room?since=", Ok(snap.clone()));
        }
        clear_sent();
        ui(|u| u.next_poll = 1_000.0);
        s.seek_to(60.0);
        poll(&mut s, 13.3, &mut tx);
        assert_eq!(sent_log().iter().filter(|(p, _)| p == "/api/room/jump").count(), 1, "the host's seek posts once: {:?}", sent_log());
        assert!(!sent_log().iter().any(|(p, _)| p == "/api/room/play"));
        poll(&mut s, 13.4, &mut tx);
        assert_eq!(sent_log().iter().filter(|(p, _)| p == "/api/room/jump").count(), 1, "no second seek report while one is in flight: {:?}", sent_log());
    }

    #[test]
    fn a_guest_with_no_player_is_still_looking_until_a_player_is_checked() {
        let mut s = state();
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), runtime_ms: 100_000, ..Default::default() };
        let snap = guest_snap(view_of(media), false, 0);
        s.clock = 1.0;
        adopt(&mut s, snap.clone());
        assert_eq!(situation(&s), Own::Looking, "no player open is not the same as checked and missing");
        clear_sent();
        tell_has(&mut s);
        let log = sent_log();
        assert!(log.iter().any(|(p, b)| p == "/api/room/play" && b.contains("\"looking\"")), "the host hears looking, not none");
        assert!(!log.iter().any(|(_, b)| b.contains("\"none\"")));
        s.play(crate::Playing { media_key: "movie|none|2".into(), title: "Other".into(), ..Default::default() }, vec![]);
        assert_eq!(situation(&s), Own::Missing);
    }

    #[test]
    fn a_guest_only_follows_the_rooms_film_episode_or_channel() {
        let mut s = state();
        played(&mut s, crate::Playing { media_key: "movie|none|2".into(), title: "Other Film".into(), ..Default::default() });
        let film = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), runtime_ms: 100_000, ..Default::default() };
        adopt(&mut s, guest_snap(view_of(film), true, 0));
        assert!(!follow_guest(&mut s), "a guest playing another film is left alone");
        played(&mut s, crate::Playing { media_key: "ep|p|9/1-1".into(), title: "Show".into(), show: true, tmdb: Some(9), season: Some(1), episode: Some(1), ..Default::default() });
        let episode = Media {
            kind: "episode".into(), ids: vec![("tmdb".into(), "9".into())], title: "Show".into(),
            season: Some(1), episode: Some(5), runtime_ms: 100_000, ..Default::default()
        };
        let ep_snap = guest_snap(view_of(episode), true, 0);
        adopt(&mut s, ep_snap.clone());
        assert!(!follow_guest(&mut s), "S1E1 is not S1E5");
        assert_eq!(situation(&s), Own::Missing, "another episode is not has this copy");
        played(&mut s, crate::Playing { media_key: "ep|p|9/1-5".into(), title: "Show".into(), show: true, tmdb: Some(9), season: Some(1), episode: Some(5), ..Default::default() });
        assert_eq!(situation(&s), Own::Own);
        assert!(follow_guest(&mut s), "the same episode follows the room");
        played(&mut s, crate::Playing { media_key: "live|game|2".into(), title: "Other Game".into(), ..Default::default() });
        let game = Media { kind: "live".into(), title: "Final".into(), channel: Some("live|game|1".into()), ..Default::default() };
        adopt(&mut s, guest_snap(view_of(game), true, 0));
        assert!(!follow_guest(&mut s), "another channel is not the room's game");
    }

    /// A conflicting shared id beats a matching title, so another show's episode with the same label is missing,
    /// not this copy, and is not driven by the room; without a shared id namespace the title still matches.
    #[test]
    fn a_different_shows_episode_with_the_same_label_is_not_the_rooms_copy() {
        let mut s = state();
        played(&mut s, crate::Playing {
            media_key: "ep|p|8/1-1".into(), title: "S1 E1 · Pilot".into(), show: true,
            tmdb: Some(8), season: Some(1), episode: Some(1), ..Default::default()
        });
        let room = Media {
            kind: "episode".into(), ids: vec![("tmdb".into(), "9".into())], title: "S1 E1 · Pilot".into(),
            season: Some(1), episode: Some(1), runtime_ms: 100_000, ..Default::default()
        };
        s.clock = 1.0;
        adopt(&mut s, joined_guest(three_view(room, true, 0), "g-ada", true, 0, 1));
        assert_eq!(situation(&s), Own::Missing, "another show's episode is not this copy");
        assert!(!follow_guest(&mut s), "another show's episode is not paused or seeked to the room's place");
        let local = crate::Playing { media_key: "own:film.mkv".into(), title: "Dune".into(), ..Default::default() };
        let film = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), ..Default::default() };
        assert!(same_playing(&local, 0.0, &film), "a key-only local file and a TMDB film share no namespace, so the title matches");
        let other = crate::Playing { media_key: "movie|p|8".into(), title: "Dune".into(), tmdb: Some(8), ..Default::default() };
        let film9 = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "9".into())], title: "Dune".into(), ..Default::default() };
        assert!(!same_playing(&other, 0.0, &film9), "conflicting TMDB ids are different films even with the same title");
    }

    /// A room asks core with its last revision as a long poll, keeps that one ask out until answered, and does not
    /// ask again every 750 ms. Its answer starts the next long poll from the new revision at once.
    #[test]
    fn a_room_long_polls_with_since_and_does_not_ask_every_750_ms() {
        let mut s = state();
        let media = Media { kind: "movie".into(), title: "Dune".into(), ..Default::default() };
        let snap = Snapshot { rev: 7, ..guest_snap(view_of(media), false, 0) };
        s.clock = 10.0;
        adopt(&mut s, snap.clone());
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 10.0, &mut tx);
        assert_eq!(sent_log().iter().filter(|x| x.0.starts_with("/api/room?since=")).count(), 1);
        assert_eq!(sent_log().iter().find(|x| x.0.starts_with("/api/room?since=")).map(|x| x.0.as_str()), Some("/api/room?since=7"));
        // No second ask while the long poll is out, however long it waits; with no player no local wake either.
        clear_sent();
        let mut tx = Tx::default();
        assert!(!poll(&mut s, 10.75, &mut tx));
        assert!(!poll(&mut s, 30.0, &mut tx));
        assert!(sent_log().is_empty(), "one long poll, not a 750 ms ask: {:?}", sent_log());
        assert!(tx.wakes.is_empty(), "an idle room with a long poll out needs no timer");
        // Its answer, through the callback poll registered, adopts the changed snapshot and the next poll uses its rev.
        let next = Snapshot { rev: 8, ..snap };
        answer_snap(&mut s, "/api/room?since=", Ok(next));
        clear_sent();
        let _ = poll(&mut s, 10.2, &mut tx);
        assert_eq!(sent_log().iter().find(|x| x.0.starts_with("/api/room?since=")).map(|x| x.0.as_str()), Some("/api/room?since=8"));
        // A failed ask waits before trying again instead of spinning.
        answer_snap(&mut s, "/api/room?since=", Err("http status: 503".into()));
        clear_sent();
        let _ = poll(&mut s, 10.3, &mut tx);
        assert!(!sent_log().iter().any(|x| x.0.starts_with("/api/room?since=")), "not before the back-off: {:?}", sent_log());
        clear_sent();
        let _ = poll(&mut s, 12.3, &mut tx);
        assert!(sent_log().iter().any(|x| x.0 == "/api/room?since=8"));
    }

    #[test]
    fn a_refused_room_call_shows_its_reason() {
        let mut s = state();
        apply_reply(&mut s, Err("http status: 404".into()));
        assert_eq!(notice(&s).as_deref(), Some("That room code has expired or doesn't exist."));
        apply_reply(&mut s, Err("HTTP 401".into()));
        assert_eq!(notice(&s).as_deref(), Some("Sign in to use watch together."));
        apply_reply(&mut s, Err("http status: 409".into()));
        assert!(notice(&s).is_some_and(|n| n.contains("already open")));
        apply_reply(&mut s, Err("connection refused".into()));
        assert_eq!(notice(&s).as_deref(), Some("Can't reach the room service."));
        apply_reply(&mut s, Ok(json!({ "error": "The room has ended." })));
        assert_eq!(notice(&s).as_deref(), Some("The room has ended."));
    }

    /// A pause by another member reaches this guest's own player through the app's poll, not just the helper.
    #[test]
    fn a_pause_by_another_moves_our_guest_player() {
        let mut s = state();
        s.account = None;
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        played(&mut s, item);
        #[cfg(engine)]
        { s.play.as_mut().unwrap().video = Some(Box::new(FakeVideo { surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(true) })); }
        let media = media_of(&s.play.as_ref().unwrap().item, 0.0);
        let snap = Snapshot {
            open: true, role: "guest".into(), you: "g".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 2,
            view: Some(View { playback: Playback { media: Some(media), playing: true, at_ms: 0, host_ms: 0, seq: 1, by: "h".into(), what: "played".into() }, ..view_of(Media::default()) }),
            sync: Some(Sync { playing: false, at_ms: 0 }), ..Default::default()
        };
        s.clock = 1.0;
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 100.0);
        let before = s.play.as_ref().unwrap().playing();
        let mut tx = Tx::default();
        crate::poll(&mut s, 1.0, &mut tx);
        assert_ne!(s.play.as_ref().unwrap().playing(), before, "a pause from the room pauses our own player");
    }

    /// A room link from the site opens the join form with its code already filled; other links do nothing.
    #[test]
    fn a_room_link_opens_join_with_its_code() {
        assert_eq!(link_code("https://zedtv.jask-aran.com/r/ab-cd2345?x=1").as_deref(), Some("ABCD2345"));
        assert_eq!(link_code("https://zedtv.jask-aran.com/r/ABCD23"), Some("ABCD23".into()));
        assert_eq!(link_code("https://zedtv.jask-aran.com/pair"), None);
        assert_eq!(link_code("https://elsewhere.test/r/ABCD2345"), None);
        assert_eq!(link_code("https://zedtv.jask-aran.com/r/AB"), None);
        let mut s = state();
        let mut tx = Tx::default();
        clear_sent();
        accept_link(&mut s, "ab-cd2345", &mut tx);
        assert!(s.devices.open && join_form(&s), "the join form is shown");
        assert_eq!(s.room_code_edit.text, "ABCD2345");
        assert!(sent_log().is_empty(), "opening the form asks core nothing");
    }

    /// A quiet poll with a room open copies no room snapshot: follow, has and report read it in place.
    #[test]
    fn a_quiet_poll_copies_no_room_snapshot() {
        let mut s = state();
        s.account = None;
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        s.play(item, vec![]);
        let media = media_of(&s.play.as_ref().unwrap().item, 0.0);
        let mut snap = Snapshot {
            open: true, role: "guest".into(), you: "g".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 2,
            view: Some(View { playback: Playback { media: Some(media), playing: true, at_ms: 0, host_ms: 0, seq: 1, by: "h".into(), what: "played".into() }, ..view_of(Media::default()) }),
            sync: Some(Sync { playing: true, at_ms: 0 }), ..Default::default()
        };
        snap.chat = (0..100).map(|i| Line { from: "h".into(), name: "Sam".into(), text: format!("line {i}"), at: i }).collect();
        s.clock = 1.0;
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 100.0);
        clear_snapshot_clones();
        let mut tx = Tx::default();
        for i in 0..20 { crate::poll(&mut s, 1.0 + i as f64 * 0.01, &mut tx); }
        assert_eq!(snapshot_clones(), 0, "each poll copied the room snapshot");
    }

    /// Leaving the player leaves an open room instead of keeping its seat or connection.
    #[test]
    fn closing_the_player_leaves_an_open_room() {
        clear_sent();
        let mut s = state();
        let mut tx = Tx::default();
        let snap = Snapshot { open: true, role: "guest".into(), you: "g".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1, ..Default::default() };
        adopt(&mut s, snap);
        s.stop(&mut tx);
        assert_eq!(sent_log().first().map(|x| x.0.as_str()), Some("/api/room/leave"));
    }

    #[test]
    fn a_quiet_poll_and_player_chrome_build_no_media_copies() {
        let mut s = state();
        s.account = None;
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        s.play(item, vec![]);
        let media = media_of(&s.play.as_ref().unwrap().item, 0.0);
        let playing = s.play.as_ref().unwrap().playing();
        for role in ["guest", "host"] {
            let snap = Snapshot {
                open: true, role: role.into(), you: if role == "guest" { "g".into() } else { "h".into() }, state: "joined".into(), code: "ABCD2345".into(), rev: 2,
                view: Some(View { playback: Playback { media: Some(media.clone()), playing, at_ms: 0, host_ms: 0, seq: 1, by: "h".into(), what: "played".into() }, ..view_of(media.clone()) }),
                sync: Some(Sync { playing, at_ms: 0 }), ..Default::default()
            };
            s.clock = 1.0;
            adopt(&mut s, snap);
            ui(|u| { u.next_poll = 100.0; u.report_in_flight = false; });
            clear_media_builds();
            let mut tx = Tx::default();
            for i in 0..20 { crate::poll(&mut s, 1.0 + i as f64 * 0.01, &mut tx); }
            let _ = situation(&s);
            let _ = chrome(&s);
            assert_eq!(media_builds(), 0, "{role}: a quiet poll, situation or chrome built a media copy");
        }
    }

    /// Acting in an open room reads what the room says in place instead of copying its snapshot and chat.
    #[test]
    fn room_actions_do_not_copy_the_snapshot() {
        let mut s = state();
        s.account = None;
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        s.play(item, vec![]);
        let media = media_of(&s.play.as_ref().unwrap().item, 0.0);
        let mut snap = Snapshot {
            open: true, role: "guest".into(), you: "g".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 2,
            view: Some(View { playback: Playback { media: Some(media), playing: false, at_ms: 0, host_ms: 0, seq: 1, by: "h".into(), what: "played".into() }, ..view_of(Media::default()) }),
            sync: Some(Sync { playing: false, at_ms: 0 }), ..Default::default()
        };
        snap.chat = (0..100).map(|i| Line { from: "h".into(), name: "Sam".into(), text: format!("line {i}"), at: i }).collect();
        s.clock = 1.0;
        adopt(&mut s, snap);
        clear_sent();
        clear_snapshot_clones();
        let mut tx = Tx::default();
        player_action(&mut s, true, 1_000, &mut tx);
        toggle_play(&mut s, false, &mut tx);
        jump_to(&mut s, 5_000, &mut tx);
        leave_room(&mut s, &mut tx);
        assert_eq!(sent_log().iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
            ["/api/room/play", "/api/room/play", "/api/room/jump", "/api/room/leave"], "the room actions reached core");
        assert_eq!(snapshot_clones(), 0, "acting in a room copied its snapshot");
    }

    /// A quiet poll and the player's status read the room's media in place: no copy and no debug signature every frame.
    #[test]
    fn a_quiet_poll_and_player_status_copy_or_format_no_room_media() {
        let mut s = state();
        s.account = None;
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        s.play(item, vec![]);
        let media = media_of(&s.play.as_ref().unwrap().item, 0.0);
        let playing = s.play.as_ref().unwrap().playing();
        let snap = Snapshot {
            open: true, role: "guest".into(), you: "g".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 2,
            view: Some(View { playback: Playback { media: Some(media.clone()), playing, at_ms: 0, host_ms: 0, seq: 1, by: "h".into(), what: "played".into() }, ..view_of(media.clone()) }),
            sync: Some(Sync { playing, at_ms: 0 }), ..Default::default()
        };
        s.clock = 1.0;
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 100.0);
        clear_media_copies();
        let mut tx = Tx::default();
        for i in 0..20 { crate::poll(&mut s, 1.0 + i as f64 * 0.01, &mut tx); }
        for _ in 0..20 { let _ = situation(&s); let _ = with_chrome(&s, |_| ()); }
        assert_eq!((media_clones(), media_debugs()), (0, 0), "a quiet poll or player frame copied or formatted the room's media");
    }

    #[test]
    fn adopting_the_same_snapshot_again_copies_nothing_and_reports_no_change() {
        let mut s = state();
        let snap = Snapshot { open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 4, ..Default::default() };
        s.clock = 1.0;
        assert!(adopt(&mut s, snap.clone()), "the first snapshot is a change");
        let again = snap.clone();
        clear_snapshot_clones();
        s.clock = 2.0;
        assert!(!adopt(&mut s, again));
        assert_eq!(snapshot_clones(), 0, "adopting an unchanged snapshot copied it");
        let mut newer = snap;
        newer.rev = 5;
        assert!(adopt(&mut s, newer), "a newer snapshot is a change");
        assert_eq!(snapshot(&s).rev, 5);
    }

    #[test]
    fn a_quiet_guest_poll_does_not_rebuild_the_has_key() {
        let mut s = state();
        s.account = None;
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        s.play(item, vec![]);
        let media = media_of(&s.play.as_ref().unwrap().item, 0.0);
        let playing = s.play.as_ref().unwrap().playing();
        let snap = Snapshot {
            open: true, role: "guest".into(), you: "g".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 2,
            view: Some(View { playback: Playback { media: Some(media.clone()), playing, at_ms: 0, host_ms: 0, seq: 2, by: "h".into(), what: "played".into() }, ..view_of(media.clone()) }),
            sync: Some(Sync { playing, at_ms: 0 }), ..Default::default()
        };
        s.clock = 1.0;
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 100.0);
        clear_sent();
        clear_has_keys();
        let mut tx = Tx::default();
        for i in 0..20 { crate::poll(&mut s, 1.0 + i as f64 * 0.01, &mut tx); }
        assert_eq!(sent_log().iter().filter(|(p, _)| p == "/api/room/play").count(), 1, "the guest told the host once");
        assert_eq!(has_keys(), 1, "a quiet poll rebuilt the has key");
    }

    #[test]
    fn an_active_toast_and_reaction_are_not_cloned_by_a_quiet_poll() {
        let mut s = state();
        s.clock = 1.0;
        let snap = Snapshot {
            open: false, state: "off".into(), code: "ABCD2345".into(), rev: 1,
            reaction: Some(Reaction { from: "g".into(), name: "Ada".into(), what: "heart".into(), at: 1 }),
            ..Default::default()
        };
        adopt(&mut s, snap);
        ui(|u| u.toast = Some(Toast { text: "Ada paused".into(), until: 10.0 }));
        clear_room_clones();
        let mut tx = Tx::default();
        crate::poll(&mut s, 1.5, &mut tx);
        assert_eq!((toast_clones(), reaction_clones()), (0, 0), "a quiet poll cloned the active toast or reaction");
        crate::poll(&mut s, 11.0, &mut tx);
        assert!(ui(|u| u.toast.is_none() && u.reaction.is_none() && u.reaction_at.is_none()), "expiry clears the toast and reaction");
    }

    #[test]
    fn a_guest_opens_their_best_own_copy_at_the_rooms_place_with_three_members() {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), runtime_ms: 7_200_000, ..Default::default() };
        let view = three_view(media.clone(), false, 120_000);
        // Ada has something else playing: the room's title replaces it from her own best match.
        let mut s = state();
        played(&mut s, crate::Playing { media_key: "movie|other|9".into(), title: "Other".into(), tmdb: Some(9), ..Default::default() });
        s.clock = 5.0;
        adopt(&mut s, joined_guest(view.clone(), "g-ada", false, 120_000, 3));
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 5.0, &mut tx);
        let asked = answer_get(&mut s, "/api/sources/movie/1", Ok(json!({
            "sources": [
                { "key": "movie|ada|worse", "origin": "playlist", "recommended": false },
                { "key": "movie|ada|best", "origin": "playlist", "recommended": true }
            ]
        })));
        assert_eq!(asked, "/api/sources/movie/1");
        let p = s.play.as_ref().expect("Ada's own copy opened");
        assert_eq!(p.item.media_key, "movie|ada|best", "the best own copy, not the first row");
        assert_eq!(p.item.title, "Dune");
        assert_eq!(p.item.start, Some(120_000), "at the room's place");
        assert_eq!(p.offset, 120.0, "the player starts there");
        assert_eq!(situation(&s), Own::Own);
        // The same room and the second guest: Bea's own source gives her a different copy at the same place.
        let mut b = state();
        b.clock = 5.0;
        adopt(&mut b, joined_guest(view, "g-bea", false, 120_000, 3));
        clear_sent();
        let _ = poll(&mut b, 5.0, &mut tx);
        answer_get(&mut b, "/api/sources/movie/1", Ok(json!({
            "sources": [{ "key": "movie|bea|own", "origin": "server", "recommended": true }]
        })));
        let bp = b.play.as_ref().expect("Bea's own copy opened");
        assert_eq!(bp.item.media_key, "movie|bea|own");
        assert_eq!(bp.item.start, Some(120_000));
        // Nothing beyond core's local sources and the room long poll was asked for this title.
        let paths: Vec<String> = sent_log().into_iter().map(|x| x.0).collect();
        assert!(paths.iter().all(|p| p.starts_with("/api/room") || p.starts_with("/api/sources/movie/") || p == "/api/room/play"), "{paths:?}");
        assert!(!paths.iter().any(|p| p.starts_with("/api/probe") || p.starts_with("/api/live")), "no provider ask to find a copy: {paths:?}");
    }

    #[test]
    fn a_late_joiner_opens_their_own_episode_at_the_rooms_place() {
        let media = Media {
            kind: "episode".into(), ids: vec![("tmdb".into(), "9".into())], title: "Show".into(),
            season: Some(1), episode: Some(5), runtime_ms: 1_800_000, ..Default::default()
        };
        let mut s = state();
        s.clock = 4.0;
        // No clock sync yet, as for a late joiner before the first round trip: the host's paused place is exact.
        let mut snap = joined_guest(three_view(media, false, 300_000), "g-ada", false, 300_000, 2);
        snap.sync = None;
        adopt(&mut s, snap);
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 4.0, &mut tx);
        let asked = answer_get(&mut s, "/api/show-sources/9", Ok(json!({
            "sources": [], "seasons": [{ "season": 1, "episodes": [
                { "season": 1, "episode": 5, "default": { "key": "ep|ada|9/1-5", "origin": "playlist" } }
            ] }]
        })));
        assert_eq!(asked, "/api/show-sources/9");
        let p = s.play.as_ref().expect("the room's episode opened");
        assert_eq!(p.item.media_key, "ep|ada|9/1-5");
        assert!(p.item.show && p.item.tmdb == Some(9) && p.item.season == Some(1) && p.item.episode == Some(5));
        assert_eq!(p.item.start, Some(300_000), "the late joiner lands at the room's place");
        assert_eq!(p.offset, 300.0);
        // The show's own copy was read from cached lists: no provider lookup and no probing.
        let paths: Vec<String> = sent_log().into_iter().map(|x| x.0).collect();
        assert!(!paths.iter().any(|p| p.starts_with("/api/title") || p.starts_with("/api/probe") || p.starts_with("/api/live")), "{paths:?}");
    }

    /// A guest whose own sources hold the room's title keeps saying own while another film is on their player, not
    /// none; only a source check that finds nothing may report none.
    #[test]
    fn a_guest_playing_another_film_never_reports_its_own_copy_as_missing() {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), runtime_ms: 7_200_000, ..Default::default() };
        let mut s = state();
        s.clock = 5.0;
        adopt(&mut s, joined_guest(three_view(media, true, 0), "g-ada", true, 0, 1));
        played(&mut s, crate::Playing { media_key: "movie|ada|other".into(), title: "Other Film".into(), tmdb: Some(2), ..Default::default() });
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 5.0, &mut tx);
        answer_get(&mut s, "/api/sources/movie/1", Ok(json!({ "sources": [{ "key": "movie|ada|1", "origin": "playlist", "recommended": true }] })));
        assert_eq!(s.play.as_ref().expect("Ada's own copy opened").item.media_key, "movie|ada|1");
        clear_sent();
        let _ = poll(&mut s, 5.1, &mut tx);
        assert!(sent_log().iter().any(|(p, b)| p == "/api/room/play" && b.contains("\"own\"")), "the guest tells the host it has the title: {:?}", sent_log());
        // Another film on the player is not a missing source.
        played(&mut s, crate::Playing { media_key: "movie|ada|other".into(), title: "Other Film".into(), tmdb: Some(2), ..Default::default() });
        clear_sent();
        tell_has(&mut s);
        assert!(!sent_log().iter().any(|(p, b)| p == "/api/room/play" && b.contains("\"none\"")), "another film playing is not none: {:?}", sent_log());
        // A failed source check is not none either.
        let _ = poll(&mut s, 5.2, &mut tx);
        answer_get(&mut s, "/api/sources/movie/1", Err("http status: 503".into()));
        clear_sent();
        let _ = poll(&mut s, 5.3, &mut tx);
        assert!(!sent_log().iter().any(|(p, b)| p == "/api/room/play" && b.contains("\"none\"")), "a failed source check is not none: {:?}", sent_log());
    }

    #[test]
    fn a_guest_with_no_copy_is_told_and_stays_in_the_room() {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "42".into())], title: "Missing Film".into(), runtime_ms: 5_000_000, ..Default::default() };
        let snap = joined_guest(three_view(media, true, 60_000), "g-bea", true, 60_000, 1);
        let mut s = state();
        s.clock = 2.0;
        adopt(&mut s, snap);
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 2.0, &mut tx);
        answer_get(&mut s, "/api/sources/movie/42", Ok(json!({ "sources": [] })));
        assert!(s.play.is_none(), "no stream was opened");
        assert_eq!(situation(&s), Own::Missing, "told it isn't in their sources");
        assert!(snapshot(&s).open && snapshot(&s).role == "guest", "and may stay in the room");
        clear_sent();
        let _ = poll(&mut s, 3.0, &mut tx);
        assert!(!sent_log().iter().any(|x| x.0.starts_with("/api/sources/")), "a missing title is not asked for in a loop: {:?}", sent_log());
    }

    #[test]
    fn a_failed_source_ask_is_tried_again_after_a_wait() {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "7".into())], title: "Dune".into(), ..Default::default() };
        let mut s = state();
        s.clock = 2.0;
        adopt(&mut s, joined_guest(three_view(media, true, 0), "g-ada", true, 0, 1));
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 2.0, &mut tx);
        answer_get(&mut s, "/api/sources/movie/7", Err("http status: 503".into()));
        assert_eq!(situation(&s), Own::Looking, "a failed ask is not turned into missing for good");
        clear_sent();
        let _ = poll(&mut s, 3.0, &mut tx);
        assert!(!sent_log().iter().any(|x| x.0.starts_with("/api/sources/")), "it waits before asking again: {:?}", sent_log());
        let _ = poll(&mut s, 7.0, &mut tx);
        assert!(sent_log().iter().any(|x| x.0 == "/api/sources/movie/7"), "then tries again: {:?}", sent_log());
    }

    #[test]
    fn an_answer_for_the_old_title_never_opens_it_after_the_room_changed() {
        let first = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "First".into(), ..Default::default() };
        let second = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "2".into())], title: "Second".into(), ..Default::default() };
        let mut s = state();
        s.clock = 1.0;
        adopt(&mut s, joined_guest(three_view(first, true, 0), "g-ada", true, 0, 1));
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 1.0, &mut tx);
        // The room moves on before the first source answer lands: its long poll brings the new title.
        let moved = joined_guest(three_view(second.clone(), true, 0), "g-ada", true, 0, 2);
        answer_snap(&mut s, "/api/room?since=1", Ok(moved));
        answer_get(&mut s, "/api/sources/movie/1", Ok(json!({ "sources": [{ "key": "movie|ada|1", "recommended": true }] })));
        assert!(s.play.is_none(), "the stale answer did not open the old title");
        let _ = poll(&mut s, 1.1, &mut tx);
        // Only the new title's lookup goes out.
        let path = answer_get(&mut s, "/api/sources/movie/2", Ok(json!({ "sources": [{ "key": "movie|ada|2", "recommended": true }] })));
        assert_eq!(path, "/api/sources/movie/2");
        assert_eq!(s.play.as_ref().unwrap().item.media_key, "movie|ada|2");
    }

    #[test]
    fn a_guest_opens_the_same_live_game_from_their_own_source_with_three_members() {
        let media = Media { kind: "live".into(), title: "Lakers vs Celtics".into(), channel: Some("game:nba:401".into()), ..Default::default() };
        let view = three_view(media.clone(), true, 0);
        let run_guest = |you: &str, own_key: &str| {
            let mut s = state();
            s.clock = 6.0;
            adopt(&mut s, joined_guest(view.clone(), you, true, 0, 4));
            clear_sent();
            let mut tx = Tx::default();
            let _ = poll(&mut s, 6.0, &mut tx);
            let asked = answer_get(&mut s, "/api/search/all?q=", Ok(json!({
                "channels": [],
                "games": [{ "id": "nba:401", "title": "Lakers vs Celtics", "live": true, "ways": 2 }]
            })));
            assert!(asked.contains("Lakers%20vs%20Celtics") || asked.contains("Lakers+vs+Celtics"), "the title is escaped in the ask: {asked}");
            answer_get(&mut s, "/api/live/on", Ok(json!({
                "listings": [{ "id": "nba:401", "title": "Lakers vs Celtics", "on": true, "finished": false,
                    "ways": [{ "when": "now", "copies": [own_key] }] }]
            })));
            s.play.as_ref().map(|p| (p.item.media_key.clone(), p.item.title.clone()))
        };
        assert_eq!(run_guest("g-ada", "ada|sports"), Some(("live|ada|sports".into(), "Lakers vs Celtics".into())));
        assert_eq!(run_guest("g-bea", "bea|sports"), Some(("live|bea|sports".into(), "Lakers vs Celtics".into())));
    }

    #[test]
    fn a_guest_opens_the_same_live_channel_from_their_own_source() {
        let media = Media { kind: "live".into(), title: "News at Ten".into(), channel: Some("BBC One".into()), ..Default::default() };
        let mut s = state();
        s.clock = 6.0;
        adopt(&mut s, joined_guest(three_view(media, true, 0), "g-ada", true, 0, 4));
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 6.0, &mut tx);
        answer_get(&mut s, "/api/search/all?q=", Ok(json!({
            "games": [],
            "channels": [{ "key": "GB:bbc one", "name": "BBC One", "keys": ["ada|bbc"], "on": [[0, 1000, "News at Ten"]] }]
        })));
        let p = s.play.as_ref().expect("the channel opened from Ada's own source");
        assert_eq!(p.item.media_key, "live|ada|bbc");
        assert_eq!(p.item.subtitle.as_deref(), Some("BBC One"), "the guest's channel name matches the room's");
        assert_eq!(p.item.title, "News at Ten");
    }

    #[test]
    fn live_is_not_kept_in_step_unless_the_host_sends_their_stream() {
        let media = Media { kind: "live".into(), title: "Lakers vs Celtics".into(), ..Default::default() };
        let mut s = state();
        played(&mut s, crate::Playing { media_key: "live|own|1".into(), title: "Lakers vs Celtics".into(), ..Default::default() });
        let want = !s.play.as_ref().unwrap().playing();
        let mut view = three_view(media, true, 0);
        view.sharing.on = false;
        adopt(&mut s, joined_guest(view.clone(), "g-ada", want, 0, 1));
        assert!(!follow_guest(&mut s), "own live copy is left alone without the host's stream");
        view.sharing.on = true;
        adopt(&mut s, joined_guest(view, "g-ada", want, 0, 2));
        assert!(follow_guest(&mut s), "with the host's stream the room's play state is followed");
    }

    /// A guest in a room watching a film at 120 s with the host sending their stream.
    fn host_stream_snapshot() -> (Snapshot, String) {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), runtime_ms: 7_200_000, ..Default::default() };
        let ident = media_ident(&media);
        let mut view = three_view(media, false, 120_000);
        view.sharing = Sharing { on: true, up_bps: SHARE_UP_BPS, fits: true, ticket: Some("ticket".into()), item: Some(ident.clone()), generation: 1 };
        let mut snap = joined_guest(view, "g-ada", false, 120_000, 1);
        let url = "http://127.0.0.1:9/api/room/media".to_string();
        snap.media = Some(RoomMedia { url: url.clone(), item: ident, generation: 1, live: false, ranges: true });
        (snap, url)
    }

    /// The host's stream starts and can be chosen only where a player can open its local address; both answers are
    /// tested in one build, whichever engine it has.
    #[test]
    fn the_hosts_stream_starts_and_is_chosen_only_where_a_player_can_open_it() {
        {
            let _playable = HostStreamPlayable::set(false);
            let (snap, _) = host_stream_snapshot();
            let mut s = state();
            s.account = None;
            s.clock = 1.0;
            adopt(&mut s, snap);
            maybe_host_stream(&mut s);
            assert!(s.play.is_none(), "the host's stream does not start without a player");
            watch_host_stream(&mut s);
            assert!(s.play.is_none(), "choosing the host's stream does nothing without a player");
        }
        {
            let _playable = HostStreamPlayable::set(true);
            let (snap, url) = host_stream_snapshot();
            let mut s = state();
            s.account = None;
            s.clock = 1.0;
            adopt(&mut s, snap);
            #[cfg(engine)]
            crate::test_backend(Box::new(FakeVideo { surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(false) }));
            maybe_host_stream(&mut s);
            let p = s.play.as_ref().expect("the host's stream starts with a player");
            assert_eq!(p.item.room_media.as_deref(), Some(url.as_str()));
            assert_eq!(p.item.start, Some(120_000), "at the room's place");
        }
    }

    /// A guest with a copy of their own chooses the host's stream: it starts at the room's non-zero place.
    #[cfg(engine)]
    #[test]
    fn choosing_the_hosts_stream_plays_it_at_the_rooms_place_even_with_a_copy_of_ones_own() {
        let (snap, url) = host_stream_snapshot();
        let mut s = state();
        s.account = None;
        s.clock = 1.0;
        adopt(&mut s, snap);
        crate::test_backend(Box::new(FakeVideo { surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(false) }));
        played(&mut s, crate::Playing { media_key: "movie|ada|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() });
        if let Some(p) = s.play.as_mut() { p.duration = 7200.0; }
        assert_eq!(situation(&s), Own::Own, "the guest has their own copy of the room's film");
        crate::test_backend(Box::new(FakeVideo { surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(false) }));
        watch_host_stream(&mut s);
        let p = s.play.as_ref().expect("the host's stream started");
        assert_eq!(p.item.room_media.as_deref(), Some(url.as_str()));
        assert_eq!(p.item.start, Some(120_000), "at the room's place, not from the start");
    }

    #[test]
    fn a_hosts_live_pause_is_not_reported_unless_the_stream_is_sent() {
        let mut s = state();
        played(&mut s, crate::Playing { media_key: "live|own|1".into(), title: "Final".into(), ..Default::default() });
        let media = media_of(&s.play.as_ref().unwrap().item, 0.0);
        let flip = !s.play.as_ref().unwrap().playing();
        let mut view = three_view(media, flip, 0);
        view.playback.playing = flip;
        let snap = |view: View, rev: u64| Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev, view: Some(view),
            ..Default::default()
        };
        s.clock = 1.0;
        adopt(&mut s, snap(view.clone(), 1));
        clear_sent();
        report_host(&mut s, 1.0);
        assert!(sent_log().is_empty(), "a live pause is local unless the host sends their stream");
        let mut view = view;
        view.sharing.on = true;
        adopt(&mut s, snap(view, 2));
        report_host(&mut s, 1.2);
        assert_eq!(sent_log().first().map(|x| x.0.as_str()), Some("/api/room/play"));
    }

    #[test]
    fn a_buffering_guest_player_is_left_alone_until_it_lands() {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), runtime_ms: 3_600_000, ..Default::default() };
        let mut s = state();
        played(&mut s, crate::Playing { media_key: "movie|ada|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() });
        if let Some(p) = s.play.as_mut() {
            #[cfg(engine)]
            { p.video = None; }
            p.duration = 3_600.0;
            p.offset = 0.0;
        }
        let snap = guest_snap(three_view(media, true, 0), true, 600_000);
        s.clock = 10.0;
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 1_000.0);
        let mut tx = Tx::default();
        crate::STALLED.set(true);
        // While the player is stopped for more of its stream, the room's poll does not seek or pause it (Follower::step's waiting).
        assert!(!poll(&mut s, 10.0, &mut tx), "a stalled player is not chased");
        assert_eq!(s.play.as_ref().unwrap().offset, 0.0, "its place is left alone while it buffers");
        assert!(sent_log().iter().any(|(p, b)| p == "/api/room/waiting" && b.contains("\"on\":true")), "core is told the player is waiting");
        clear_sent();
        crate::STALLED.set(false);
        assert!(poll(&mut s, 10.0, &mut tx), "once it has landed it follows the room again");
        assert!(s.play.as_ref().unwrap().offset > 500.0, "and lands at the room's place");
        assert!(sent_log().iter().any(|(p, b)| p == "/api/room/waiting" && b.contains("\"on\":false")), "core is told it has landed");
    }

    /// A long poll may wait for its answer while the screen's clock stands still: what it brings is stamped when it
    /// lands, so the guest's copy starts at the room's place and its toast and reaction are still fresh.
    #[test]
    fn a_snapshot_that_waited_in_a_long_poll_is_stamped_when_it_lands() {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), runtime_ms: 7_200_000, ..Default::default() };
        let mut s = state();
        s.clock = 5.0;
        let mut idle = joined_guest(three_view(media.clone(), false, 0), "g-ada", false, 0, 1);
        if let Some(v) = idle.view.as_mut() {
            v.playback.media = None;
            v.playback.seq = 1;
            v.playback.by = "h".into();
            v.playback.what = "started".into();
        }
        idle.sync = None;
        clear_sent();
        adopt(&mut s, idle);
        let mut tx = Tx::default();
        let _ = poll(&mut s, 5.0, &mut tx);
        assert!(sent_log().iter().any(|(p, _)| p == "/api/room?since=1"), "the long poll is out: {:?}", sent_log());
        // Thirty seconds pass with nothing to wake the screen; the long poll brings the host starting a film at 2:00.
        let mut played = joined_guest(three_view(media, true, 120_000), "g-ada", true, 120_000, 2);
        if let Some(v) = played.view.as_mut() {
            v.playback.seq = 2;
            v.playback.by = "h".into();
            v.playback.what = "started".into();
        }
        played.reaction = Some(Reaction { from: "h".into(), name: "Sam".into(), what: "heart".into(), at: 1 });
        answer_snap_at(&mut s, "/api/room?since=", Ok(played), 35.0);
        assert!(ui(|u| (u.snap_at - 35.0).abs() < 1e-9), "the snapshot is stamped when its answer landed");
        assert!(ui(|u| u.anchor.is_some_and(|a| (a.at - 35.0).abs() < 1e-9)), "the timeline anchor is stamped then too");
        // The next frame, 35 s on, starts the guest's own copy at the room's place, not 30 s further on.
        s.clock = 35.0;
        clear_sent();
        let _ = poll(&mut s, 35.0, &mut tx);
        assert!(sent_log().iter().any(|(p, _)| p == "/api/sources/movie/1"), "the title is looked up: {:?}", sent_log());
        answer_room_get_at(&mut s, "/api/sources/movie/1", Ok(json!({
            "sources": [{ "key": "movie|ada|1", "origin": "playlist", "recommended": true }]
        })), 35.0);
        let p = s.play.as_ref().expect("the guest's copy opened");
        assert_eq!(p.item.start, Some(120_000), "starting at the room's place, not 30 s ahead of it");
        assert!(toast(&s).is_some(), "the toast adopted with the late snapshot is still showing");
        assert!(reaction(&s).is_some(), "the reaction adopted with the late snapshot is still showing");
    }

    /// A late long-poll answer does not make follow_guest add the idle wait to the room's already-current place.
    #[test]
    fn a_snapshot_that_waited_in_a_long_poll_does_not_seek_a_guest_by_the_wait() {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "1".into())], title: "Dune".into(), runtime_ms: 3_600_000, ..Default::default() };
        let mut s = state();
        s.account = None;
        // A seek on the engine moves the video's clock, not the player's offset.
        #[cfg(engine)]
        {
            crate::test_backend(Box::new(TimedVideo { surface: rune::NativeSurface::new(), at: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(100.0f64.to_bits())) }));
            crate::net::test_get("/api/logins/ask?k=movie%7Cada%7C1", Err("offline".into()));
        }
        #[cfg(not(engine))]
        crate::net::test_get("/api/probe?k=movie%7Cada%7C1&play=1", Err("offline".into()));
        played(&mut s, crate::Playing { media_key: "movie|ada|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() });
        if let Some(p) = s.play.as_mut() {
            p.duration = 3_600.0;
            p.offset = 100.0;
        }
        let first = joined_guest(three_view(media, true, 100_000), "g-ada", true, 100_000, 1);
        s.clock = 10.0;
        adopt(&mut s, first.clone());
        clear_sent();
        let mut tx = Tx::default();
        let _ = poll(&mut s, 10.0, &mut tx);
        assert!(sent_log().iter().any(|(p, _)| p == "/api/room?since=1"), "the long poll is out: {:?}", sent_log());
        let mut next = first;
        next.rev += 1;
        next.sync = Some(Sync { playing: true, at_ms: 100_000 });
        answer_snap_at(&mut s, "/api/room?since=1", Ok(next), 40.0);
        assert_eq!(ui(|u| (u.snapshot.rev, u.snap_at)), (2, 40.0), "the new snapshot is dated when it lands");
        s.clock = 40.0;
        ui(|u| u.next_poll = 1e9);
        let _ = poll(&mut s, 40.0, &mut tx);
        let p = s.play.as_ref().unwrap();
        assert_eq!((p.offset, p.time()), (100.0, 100.0), "the long poll's wait is not added to the room's place");
    }

    /// A failed source ask waits five seconds from the frame its answer landed in, not from the previous poll.
    #[test]
    fn a_failed_source_ask_waits_from_the_frame_it_failed_in() {
        let media = Media { kind: "movie".into(), ids: vec![("tmdb".into(), "7".into())], title: "Dune".into(), runtime_ms: 100_000, ..Default::default() };
        let mut s = state();
        s.clock = 5.0;
        adopt(&mut s, joined_guest(three_view(media, true, 0), "g-ada", true, 0, 1));
        let mut tx = Tx::default();
        let _ = poll(&mut s, 5.0, &mut tx);
        answer_room_get_at(&mut s, "/api/sources/movie/7", Err("http status: 503".into()), 35.0);
        assert!(ui(|u| (u.source_after - 40.0).abs() < 1e-9), "the retry is five seconds after the failure landed");
        s.clock = 35.5;
        clear_sent();
        let _ = poll(&mut s, 35.5, &mut tx);
        assert!(!sent_log().iter().any(|(p, _)| p.starts_with("/api/sources/")), "not retried before the five seconds: {:?}", sent_log());
    }

    /// A failed room long poll backs off two seconds from the frame the error landed in, not from the last poll.
    #[test]
    fn a_failed_room_ask_backs_off_from_the_frame_it_failed_in() {
        let mut s = state();
        s.clock = 5.0;
        adopt(&mut s, Snapshot { open: true, role: "guest".into(), you: "g".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1, ..Default::default() });
        let mut tx = Tx::default();
        let _ = poll(&mut s, 5.0, &mut tx);
        answer_snap_at(&mut s, "/api/room?since=", Err("http status: 503".into()), 35.0);
        s.clock = 35.5;
        clear_sent();
        let _ = poll(&mut s, 35.5, &mut tx);
        assert!(!sent_log().iter().any(|(p, _)| p.starts_with("/api/room?since=")), "still inside the back-off: {:?}", sent_log());
    }

    /// On rejoining, a guest sends its waiting state even when false, because core clears waiting when the link drops.
    #[test]
    fn a_rejoined_guest_tells_core_its_player_is_no_longer_buffering() {
        let room = |state: &str, rev: u64| Snapshot {
            open: true, role: "guest".into(), you: "g-ada".into(), state: state.into(), code: "ABCD2345".into(), rev, ..Default::default()
        };
        let mut s = state();
        s.clock = 1.0;
        adopt(&mut s, room("joined", 1));
        let mut tx = Tx::default();
        let _ = poll(&mut s, 1.0, &mut tx);
        ui(|u| u.waiting_sent = Some(true));
        answer_snap_at(&mut s, "/api/room?since=1", Ok(room("reconnecting", 2)), 2.0);
        clear_sent();
        let _ = poll(&mut s, 2.0, &mut tx);
        answer_snap_at(&mut s, "/api/room?since=2", Ok(room("joined", 3)), 3.0);
        clear_sent();
        let _ = poll(&mut s, 3.0, &mut tx);
        assert!(sent_log().iter().any(|(p, b)| p == "/api/room/waiting" && b.contains("\"on\":false")),
            "after rejoining the guest tells core its player has landed: {:?}", sent_log());
    }

    /// The host's own player buffering for five seconds catches up to the room's place when it lands, without
    /// reporting the frozen pre-stall position as a jump that would rewind everyone.
    #[test]
    fn a_host_buffering_does_not_report_its_frozen_place_as_a_jump() {
        let mut s = state();
        s.account = None;
        let item = crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() };
        s.play(item, vec![]);
        #[cfg(engine)]
        let at = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(10.0_f64.to_bits()));
        if let Some(p) = s.play.as_mut() {
            p.opened = true;
            p.duration = 3_600.0;
            p.offset = 10.0;
            #[cfg(engine)]
            { p.video = Some(Box::new(TimedVideo { surface: rune::NativeSurface::new(), at: at.clone() })); }
            #[cfg(not(engine))]
            { p.player = Some(rune::Player::url("about:blank")); }
        }
        let media = media_of(&s.play.as_ref().unwrap().item, 3_600.0);
        let mut view = three_view(media, true, 10_000);
        view.playback.seq = 2;
        view.playback.by = "h".into();
        view.playback.what = "played".into();
        let snap = Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1,
            view: Some(view), ..Default::default()
        };
        s.clock = 10.0;
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 1e9);
        clear_sent();
        let mut tx = Tx::default();
        crate::STALLED.set(true);
        poll(&mut s, 12.0, &mut tx);
        assert!(!sent_log().iter().any(|(p, _)| p == "/api/room/jump" || p == "/api/room/play"), "a stall is not a report: {:?}", sent_log());
        crate::STALLED.set(false);
        poll(&mut s, 15.0, &mut tx);
        let at_ms = (s.play.as_ref().unwrap().time() * 1000.0).round() as i64;
        assert!((at_ms - 15_000).abs() <= 50, "the host player landed at the room's expected place, got {at_ms}");
        assert!(!sent_log().iter().any(|(p, _)| p == "/api/room/jump" || p == "/api/room/play"), "buffering is not reported: {:?}", sent_log());
        #[cfg(engine)]
        { at.store(15.1_f64.to_bits(), std::sync::atomic::Ordering::Relaxed); }
        #[cfg(not(engine))]
        if let Some(p) = s.play.as_mut() { p.offset = 15.1; }
        clear_sent();
        poll(&mut s, 15.1, &mut tx);
        assert!(!sent_log().iter().any(|(p, _)| p == "/api/room/jump" || p == "/api/room/play"), "no jump after landing: {:?}", sent_log());
    }

    #[test]
    fn a_room_link_in_the_invite_carries_only_the_code() {
        let text = invite_text("ABCD2345");
        assert!(text.contains("https://zedtv.jask-aran.com/r/ABCD2345"), "{text}");
        assert!(!text.contains('#') && !text.contains('?'), "no key or name in the link: {text}");
        assert_eq!(link_code("https://zedtv.jask-aran.com/r/ABCD2345"), Some("ABCD2345".into()));
        // The Android App Link filter takes /r/ links into the app.
        let manifest = include_str!("../android/AndroidManifest.xml");
        assert!(manifest.contains("android:pathPrefix=\"/r/\""), "the manifest's autoVerify filter has /r/");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn quitting_waits_for_core_to_finish_leaving_the_room() {
        use std::io::{Read, Write};
        use std::sync::{Arc, Mutex};
        use std::sync::atomic::{AtomicBool, Ordering};
        let _lock = crate::net::test_lock();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(String::new()));
        let answered = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen2, answered2, stop2) = (seen.clone(), answered.clone(), stop.clone());
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            let mut handled = false;
            while !stop2.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
                        let mut buf = [0u8; 2048];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        *seen2.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
                        // Longer than the old two-second bound, so only a quit that waits for core sees the answer.
                        std::thread::sleep(std::time::Duration::from_millis(2300));
                        answered2.store(true, Ordering::SeqCst);
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}");
                        let _ = stream.flush();
                        handled = true;
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(std::time::Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
            handled
        });
        crate::net::set_manual_here(format!("http://{addr}"), String::new());
        reset();
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        adopt(&mut s, Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1,
            ..Default::default()
        });
        ui(|u| u.open = true);
        let mut rt = crate::with_quit_hooks(app.with_state(s)).headless_runtime((960.0, 540.0), rune::Env::new(true, 1.0));
        assert_eq!(rt.request_quit(rune::QuitReason::User), rune::QuitResponse::Quit);
        let initial = rt.quit_cleanup_status();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while rt.quit_cleanup_status() == rune::QuitCleanupStatus::Waiting && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
            rt.frame(0.0);
        }
        let did_answer = answered.load(Ordering::SeqCst);
        let completed = rt.quit_cleanup_status();
        stop.store(true, Ordering::SeqCst);
        let handled = server.join().unwrap();
        let request = seen.lock().unwrap().clone();
        crate::net::clear_manual_here();
        assert_eq!(initial, rune::QuitCleanupStatus::Waiting, "quit keeps waiting while core leaves the room");
        assert_eq!(completed, rune::QuitCleanupStatus::Completed, "the quit finished once core answered");
        assert!(handled && did_answer, "core's leave was answered before the quit finished: {request:?}");
        assert!(request.starts_with(&format!("POST /api/room/leave?wait_ms={QUIT_BUDGET_MS} ")), "the leave carries its bounded wait: {request:?}");
        assert!(!snapshot(&rt.state).open && !is_open(&rt.state), "the room is forgotten after leaving");
    }

    /// An OS session end skips Rune's quit cleanup, so `on_quit` must still send the bounded leave and wait for core's
    /// answer itself before the process can disappear.
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    #[test]
    fn session_end_leaves_the_room_before_the_quit_returns() {
        use std::io::{Read, Write};
        use std::sync::{Arc, Mutex};
        use std::sync::atomic::{AtomicBool, Ordering};
        let _lock = crate::net::test_lock();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(String::new()));
        let answered = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen2, answered2, stop2) = (seen.clone(), answered.clone(), stop.clone());
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            while !stop2.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
                        let mut buf = [0u8; 2048];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        *seen2.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_string();
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        answered2.store(true, Ordering::SeqCst);
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}");
                        let _ = stream.flush();
                        return true;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(std::time::Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
            false
        });
        crate::net::set_manual_here(format!("http://{addr}"), String::new());
        reset();
        let app = rune::App::new(rune::AppSpec::without_init("t", (960.0, 540.0), crate::ui::view));
        let mut s = crate::first_state(app.handle(), crate::prefs::Prefs { welcomed: true, ..Default::default() }, None, true, true);
        s.account = Some(crate::Account { account: "signed_in".into(), ..Default::default() });
        adopt(&mut s, Snapshot {
            open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1,
            ..Default::default()
        });
        ui(|u| u.open = true);
        let mut rt = crate::with_quit_hooks(app.with_state(s)).headless_runtime((960.0, 540.0), rune::Env::new(true, 1.0));
        assert_eq!(rt.request_quit(rune::QuitReason::SessionEnd), rune::QuitResponse::Quit);
        let answered_now = answered.load(Ordering::SeqCst);
        stop.store(true, Ordering::SeqCst);
        let handled = server.join().unwrap();
        let request = seen.lock().unwrap().clone();
        crate::net::clear_manual_here();
        assert_eq!(rt.quit_cleanup_status(), rune::QuitCleanupStatus::Idle, "Rune skips cleanup on a session end");
        assert!(handled && answered_now, "the session-end quit sent the leave and waited for core's answer: {request:?}");
        assert!(request.starts_with(&format!("POST /api/room/leave?wait_ms={SESSION_END_BUDGET_MS} ")), "the leave carries its short session-end wait: {request:?}");
        assert!(!snapshot(&rt.state).open && !is_open(&rt.state), "the room is forgotten after leaving");
    }

    #[test]
    fn moving_the_player_outside_a_room_copies_no_room_snapshot() {
        let mut s = state();
        s.account = None;
        s.play(crate::Playing { media_key: "movie|1|1".into(), title: "Dune".into(), tmdb: Some(1), ..Default::default() }, vec![]);
        clear_sent();
        clear_snapshot_clones();
        s.toggle_player();
        assert_eq!(snapshot_clones(), 0, "a play/pause outside a room copied the room snapshot");
        assert!(sent_log().is_empty(), "a play/pause outside a room told no room");
        // A host's own move is reported by poll, not from player_action, so it copies nothing either.
        adopt(&mut s, Snapshot { open: true, role: "host".into(), you: "h".into(), state: "joined".into(), code: "ABCD2345".into(), rev: 1, ..Default::default() });
        clear_snapshot_clones();
        s.toggle_player();
        assert_eq!(snapshot_clones(), 0, "the host's own play/pause copied the room snapshot");
        assert!(sent_log().is_empty(), "the host does not echo its own pause through player_action");
    }

    #[cfg(engine)]
    #[test]
    fn a_guest_follows_pauses_and_seeks_on_the_hosts_own_file() {
        let mut s = state();
        s.account = None;
        let (mut snap, _) = host_stream_snapshot();
        let v = snap.view.as_mut().unwrap();
        let room = v.playback.media.as_mut().unwrap();
        room.ids = vec![("key".into(), "own:film".into())];
        let identity = media_ident(room);
        v.sharing.item = Some(identity.clone());
        snap.media.as_mut().unwrap().item = identity;
        adopt(&mut s, snap.clone());
        crate::test_backend(Box::new(FakeVideo { surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(true) }));
        watch_host_stream(&mut s);
        let p = s.play.as_mut().unwrap();
        p.opened = true;
        assert!(p.item.tmdb.is_none());
        assert!(same_playing(&p.item, p.duration, snapshot_media(&snap).unwrap()));
        assert_eq!(situation(&s), Own::HostStream);
        assert!(follow_guest(&mut s));
        assert!(!s.play.as_ref().unwrap().playing());
        let at = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        s.play.as_mut().unwrap().video = Some(Box::new(TimedVideo { surface: rune::NativeSurface::new(), at: at.clone() }));
        snap.rev += 1;
        snap.sync = Some(Sync { playing: true, at_ms: 600_000 });
        adopt(&mut s, snap.clone());
        assert!(follow_guest(&mut s));
        assert_eq!(f64::from_bits(at.load(std::sync::atomic::Ordering::Relaxed)), 600.0);
        snap.rev += 1;
        snap.view.as_mut().unwrap().sharing.generation += 1;
        snap.media.as_mut().unwrap().generation += 1;
        snap.sync = Some(Sync { playing: true, at_ms: 900_000 });
        adopt(&mut s, snap);
        assert!(!follow_guest(&mut s), "the next copy cannot move the old player");
        assert!(room_stream_ended(&s));
    }

    #[cfg(engine)]
    #[test]
    fn a_guest_watching_the_hosts_channel_follows_a_pause_as_live_tv() {
        let mut s = state();
        s.account = None;
        let (mut snap, _) = host_stream_snapshot();
        let v = snap.view.as_mut().unwrap();
        let room = Media { kind: "live".into(), ids: vec![("key".into(), "live|u|7".into())], channel: Some("News".into()), ..Default::default() };
        let identity = media_ident(&room);
        v.playback.media = Some(room);
        v.sharing.item = Some(identity.clone());
        let stream = snap.media.as_mut().unwrap();
        stream.item = identity;
        stream.live = true;
        stream.ranges = false;
        adopt(&mut s, snap);
        crate::test_backend(Box::new(FakeVideo { surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(true) }));
        watch_host_stream(&mut s);
        let p = s.play.as_mut().unwrap();
        p.opened = true;
        assert_eq!(item_kind(&p.item), "live");
        assert_eq!(p.item.start, None);
        assert!(follow_guest(&mut s));
        assert!(!s.play.as_ref().unwrap().playing());
    }

    #[cfg(engine)]
    #[test]
    fn a_new_sharing_generation_starts_a_fresh_player_for_the_same_film() {
        let mut s = state();
        s.account = None;
        let (mut snap, _) = host_stream_snapshot();
        adopt(&mut s, snap.clone());
        crate::test_backend(Box::new(FakeVideo { surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(true) }));
        watch_host_stream(&mut s);
        let old = s.play.as_mut().unwrap();
        old.opened = true;
        let key = old.item.media_key.clone();
        snap.rev += 1;
        snap.view.as_mut().unwrap().sharing.generation += 1;
        let stream = snap.media.as_mut().unwrap();
        stream.generation += 1;
        stream.url.push_str("?stream=next");
        let url = stream.url.clone();
        adopt(&mut s, snap);
        ui(|u| u.next_poll = 100.0);
        crate::test_backend(Box::new(FakeVideo { surface: rune::NativeSurface::new(), playing: std::sync::atomic::AtomicBool::new(false) }));
        assert!(poll(&mut s, 1.0, &mut Tx::default()));
        let new = s.play.as_ref().unwrap();
        assert_ne!(new.item.media_key, key);
        assert_eq!(new.item.room_media.as_deref(), Some(url.as_str()));
        assert!(!new.opened);
        assert!(!room_stream_ended(&s));
    }
}
