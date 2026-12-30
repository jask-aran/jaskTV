//! Watch together, the part that only decides: the host's room and the follower that chases it. No clock, thread or
//! connection lives here: every time is milliseconds of each side's steady clock, and the host's app sends what these
//! methods return. A member's own player is only ever asked to play, pause, seek or change pace; what the person did is
//! told back as an Up, while what the follower itself did is never echoed.
//!
//! The host orders everything. Members are joined with `join` (or a Hello), and `take` turns what one sends into the
//! messages to pass on. A room holds eight with the host; a member who drops keeps their seat for a minute. Chat and
//! reactions pass through and are never kept. A follower measures the host's clock with the best of its last eight
//! round trips, then jumps over a second and a half, trims 120 to 1500 ms at 5%, and leaves smaller drift alone.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// The most in a room, the host included.
const MOST_MEMBERS: usize = 8;
/// How long a member who has gone keeps their place.
const RETURN_MS: i64 = 60_000;
/// The most one chat message may be, in characters.
const CHAT_MOST: usize = 500;
/// How many chat messages a member may send in one window, and how long that window is.
const CHAT_BURST: usize = 5;
const CHAT_WINDOW_MS: i64 = 5_000;
/// Off by more than this, the follower seeks; from the lower figure up to it, it trims speed; below, it runs at 1.0.
const JUMP_OVER_MS: i64 = 1_500;
const SPEED_OVER_MS: i64 = 120;
/// No second seek until this long after the last one.
const JUMP_GAP_MS: i64 = 3_000;
/// How many round trips the clock estimate keeps.
const SAMPLES: usize = 8;
/// Leaving out a small difference when the host says the same timeline again.
const SAME_TIMELINE_MS: i64 = 200;
/// A seek while the follower's own seek is being applied lands this near its target.
const ECHO_OFF_MS: i64 = 400;
/// A local change smaller than this is player drift, not a person seeking.
const MINE_DRIFT_MS: i64 = 2_500;
/// After a person's action is sent, the follower holds back this long while the host answers.
const MINE_HOLD_MS: i64 = 2_000;
/// A gap between two readings this long is a device asleep, followed by no seek.
const SLEEP_MS: i64 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Movie,
    Episode,
    Live,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Media {
    pub kind: Kind,
    pub ids: Vec<(String, String)>,
    pub title: String,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub season: Option<i32>,
    #[serde(default)]
    pub episode: Option<i32>,
    pub runtime_ms: i64,
    #[serde(default)]
    pub channel: Option<String>,
}

/// What a member has of what the room is watching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Has {
    Looking,
    Own,
    OtherVersion,
    #[default]
    None,
    HostStream,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub id: String,
    pub name: String,
    pub host: bool,
    pub here: bool,
    pub has: Has,
    pub device: String,
}

/// What changed in the playback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum What {
    Started,
    Played,
    Paused,
    Jumped,
    #[default]
    Changed,
}

/// The playback as the host ordered it: `at_ms` was where it was at `host_ms` on the host's clock.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    pub media: Option<Media>,
    pub playing: bool,
    pub at_ms: i64,
    pub host_ms: i64,
    pub seq: u64,
    pub by: String,
    pub what: What,
}

impl Default for Playback {
    fn default() -> Self {
        Playback { media: None, playing: false, at_ms: 0, host_ms: 0, seq: 0, by: String::new(), what: What::Changed }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sharing {
    pub on: bool,
    pub up_bps: u64,
    pub fits: bool,
}

impl Default for Sharing {
    fn default() -> Self {
        Sharing { on: false, up_bps: 0, fits: true }
    }
}

/// What every member is shown.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub id: String,
    pub title: String,
    pub code: String,
    pub members: Vec<Member>,
    pub playback: Playback,
    pub host_only: bool,
    pub sharing: Sharing,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum No {
    Full,
    HostOnly,
    Ended,
    Bad,
}

/// What a member sends to the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Up {
    Hello { name: String, device: String },
    Play { on: bool },
    #[serde(rename_all = "camelCase")]
    Jump { at_ms: i64 },
    Has(Has),
    Chat { text: String },
    React { what: String },
    Bye,
    Ping { n: u64 },
}

/// What the host sends to members: to all, all but one, or one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Down {
    View(View),
    Playback(Playback),
    Chat { from: String, name: String, text: String, at: i64 },
    React { from: String, name: String, what: String },
    #[serde(rename_all = "camelCase")]
    Pong { n: u64, host_ms: i64 },
    No { why: No },
    End,
}

/// Who a Down goes to. Not on the wire itself: the host turns it into its connections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum To {
    All,
    But(String),
    One(String),
}

struct Slot {
    member: Member,
    /// When they went, until when their place is kept.
    left_at: Option<i64>,
    /// When they last sent chat, to hold them to five in five seconds. The text itself is never kept.
    chat: VecDeque<i64>,
}

pub struct Room {
    id: String,
    code: String,
    members: Vec<Slot>,
    playback: Playback,
    host_only: bool,
    sharing: Sharing,
    seq: u64,
    ended: bool,
}

impl Room {
    pub fn new(id: &str, code: &str, mut host: Member, now: i64) -> Self {
        host.host = true;
        host.here = true;
        let playback = Playback { host_ms: now, by: host.id.clone(), ..Playback::default() };
        Room {
            id: id.into(),
            code: code.into(),
            members: vec![Slot { member: host, left_at: None, chat: VecDeque::new() }],
            playback,
            host_only: false,
            sharing: Sharing::default(),
            seq: 0,
            ended: false,
        }
    }

    fn host_id(&self) -> &str {
        self.members.iter().find(|s| s.member.host).map_or("", |s| s.member.id.as_str())
    }

    /// Where the playback is at `now`, on the host's clock.
    fn position_at(&self, now: i64) -> i64 {
        let p = &self.playback;
        let at = if p.playing { p.at_ms + (now - p.host_ms) } else { p.at_ms };
        at.max(0)
    }

    /// A snapshot of what every member is shown. The title is what is playing, empty before anything does.
    pub fn view(&self) -> View {
        View {
            id: self.id.clone(),
            title: self.playback.media.as_ref().map_or_else(String::new, |m| m.title.clone()),
            code: self.code.clone(),
            members: self.members.iter().map(|s| s.member.clone()).collect(),
            playback: self.playback.clone(),
            host_only: self.host_only,
            sharing: self.sharing.clone(),
            seq: self.seq,
        }
    }

    /// Adds a member, or brings back one who went less than a minute ago in the place they had.
    pub fn join(&mut self, id: &str, name: &str, device: &str, now: i64) -> Result<(), No> {
        if self.ended {
            return Err(No::Ended);
        }
        let name = name.trim();
        if id.is_empty() || name.is_empty() {
            return Err(No::Bad);
        }
        if let Some(pos) = self.members.iter().position(|s| s.member.id == id) {
            let host = self.members[pos].member.host;
            let here = self.members[pos].member.here;
            let within = self.members[pos].left_at.is_some_and(|t| now - t < RETURN_MS);
            if here || host || within {
                let changed = {
                    let slot = &mut self.members[pos];
                    let changed = !slot.member.here || slot.member.name != name || slot.member.device != device;
                    if !slot.member.here {
                        (slot.member.here, slot.left_at, slot.member.name, slot.member.device) = (true, None, name.into(), device.into());
                        slot.chat.clear();
                        if !slot.member.host {
                            slot.member.has = Has::Looking;
                        }
                    } else {
                        (slot.member.name, slot.member.device) = (name.into(), device.into());
                    }
                    changed
                };
                if changed {
                    self.seq += 1;
                }
                return Ok(());
            }
            self.members.remove(pos);
        }
        if self.members.len() >= MOST_MEMBERS {
            return Err(No::Full);
        }
        self.members.push(Slot {
            member: Member { id: id.into(), name: name.into(), host: false, here: true, has: Has::Looking, device: device.into() },
            left_at: None,
            chat: VecDeque::new(),
        });
        self.seq += 1;
        Ok(())
    }

    /// Takes what a member sent and says what the host is to pass on.
    pub fn take(&mut self, from: &str, up: Up, now: i64) -> Vec<(To, Down)> {
        if self.ended {
            return vec![(To::One(from.into()), Down::No { why: No::Ended })];
        }
        let up = match up {
            Up::Hello { name, device } => {
                return match self.join(from, &name, &device, now) {
                    Ok(()) => vec![(To::All, Down::View(self.view()))],
                    Err(why) => vec![(To::One(from.into()), Down::No { why })],
                };
            }
            other => other,
        };
        let Some(pos) = self.members.iter().position(|s| s.member.id == from && s.member.here) else {
            return vec![(To::One(from.into()), Down::No { why: No::Bad })];
        };
        let host = self.members[pos].member.host;
        let name = self.members[pos].member.name.clone();
        match up {
            Up::Hello { .. } => vec![(To::One(from.into()), Down::No { why: No::Bad })],
            Up::Ping { n } => vec![(To::One(from.into()), Down::Pong { n, host_ms: now })],
            Up::Bye => self
                .lost(from, now)
                .into_iter()
                .map(|(to, down)| (if to == To::All { To::But(from.into()) } else { to }, down))
                .collect(),
            Up::Has(h) => {
                self.members[pos].member.has = h;
                self.seq += 1;
                vec![(To::All, Down::View(self.view()))]
            }
            Up::Chat { text } => {
                if text.chars().count() > CHAT_MOST || text.trim().is_empty() {
                    return vec![(To::One(from.into()), Down::No { why: No::Bad })];
                }
                let allowed = {
                    let slot = &mut self.members[pos];
                    while slot.chat.front().is_some_and(|t| now - *t >= CHAT_WINDOW_MS) {
                        slot.chat.pop_front();
                    }
                    if slot.chat.len() >= CHAT_BURST {
                        false
                    } else {
                        slot.chat.push_back(now);
                        true
                    }
                };
                if !allowed {
                    return vec![(To::One(from.into()), Down::No { why: No::Bad })];
                }
                vec![(To::All, Down::Chat { from: from.into(), name, text, at: now })]
            }
            Up::React { what } => {
                if !matches!(what.as_str(), "heart" | "laugh" | "wow" | "sad" | "clap" | "fire") {
                    return vec![(To::One(from.into()), Down::No { why: No::Bad })];
                }
                vec![(To::All, Down::React { from: from.into(), name, what })]
            }
            Up::Play { on } => {
                if self.host_only && !host {
                    return vec![(To::One(from.into()), Down::No { why: No::HostOnly })];
                }
                if self.playback.media.is_none() {
                    return vec![(To::One(from.into()), Down::No { why: No::Bad })];
                }
                if self.playback.playing == on {
                    return Vec::new();
                }
                let at_ms = self.position_at(now);
                self.set_playback(from, on, at_ms, now, if on { What::Played } else { What::Paused });
                vec![(To::All, Down::Playback(self.playback.clone()))]
            }
            Up::Jump { at_ms } => {
                if self.host_only && !host {
                    return vec![(To::One(from.into()), Down::No { why: No::HostOnly })];
                }
                if self.playback.media.is_none() {
                    return vec![(To::One(from.into()), Down::No { why: No::Bad })];
                }
                let playing = self.playback.playing;
                self.set_playback(from, playing, at_ms.max(0), now, What::Jumped);
                vec![(To::All, Down::Playback(self.playback.clone()))]
            }
        }
    }

    fn set_playback(&mut self, by: &str, playing: bool, at_ms: i64, now: i64, what: What) {
        self.playback.playing = playing;
        self.playback.at_ms = at_ms.max(0);
        self.playback.host_ms = now;
        self.playback.seq += 1;
        self.playback.by = by.into();
        self.playback.what = what;
        self.seq += 1;
    }

    /// The host says what its player is doing. A fresh start, another title, play, pause or a seek comes back as the
    /// Playback to pass to all; the same timeline said again only freshens its anchor and sends nothing.
    pub fn host_plays(&mut self, media: Media, playing: bool, at_ms: i64, now: i64) -> Vec<(To, Down)> {
        if self.ended {
            return vec![(To::One(self.host_id().into()), Down::No { why: No::Ended })];
        }
        let at_ms = at_ms.max(0);
        let old = self.playback.clone();
        let same_media = old.media.as_ref() == Some(&media);
        // Compare with the timeline followers were last told, not the last report: a slow player's small losses add up.
        let was_at = if old.playing { old.at_ms + (now - old.host_ms) } else { old.at_ms };
        let what = if !same_media {
            Some(if old.media.is_none() { What::Started } else { What::Changed })
        } else if old.playing != playing {
            Some(if playing { What::Played } else { What::Paused })
        } else if (at_ms - was_at).abs() <= SAME_TIMELINE_MS {
            None
        } else {
            Some(What::Jumped)
        };
        let Some(what) = what else {
            return Vec::new();
        };
        let seq = old.seq + 1;
        let by = self.host_id().to_string();
        self.playback = Playback { media: Some(media), playing, at_ms, host_ms: now, seq, by, what };
        self.seq += 1;
        vec![(To::All, Down::Playback(self.playback.clone()))]
    }

    pub fn set_host_only(&mut self, on: bool) -> Vec<(To, Down)> {
        if self.ended || self.host_only == on {
            return Vec::new();
        }
        self.host_only = on;
        self.seq += 1;
        vec![(To::All, Down::View(self.view()))]
    }

    pub fn set_sharing(&mut self, on: bool, up_bps: u64, fits: bool) -> Vec<(To, Down)> {
        if self.ended {
            return Vec::new();
        }
        let sharing = Sharing { on, up_bps, fits };
        if self.sharing == sharing {
            return Vec::new();
        }
        self.sharing = sharing;
        self.seq += 1;
        vec![(To::All, Down::View(self.view()))]
    }

    /// A member's connection went. Their place is kept for a minute.
    pub fn lost(&mut self, id: &str, now: i64) -> Vec<(To, Down)> {
        if self.ended {
            return Vec::new();
        }
        let Some(slot) = self.members.iter_mut().find(|s| s.member.id == id) else {
            return Vec::new();
        };
        if !slot.member.here {
            return Vec::new();
        }
        slot.member.here = false;
        slot.left_at = Some(now);
        slot.chat.clear();
        self.seq += 1;
        vec![(To::All, Down::View(self.view()))]
    }

    /// Removes those whose minute has passed, and forgets chat times that no longer count.
    pub fn tick(&mut self, now: i64) -> Vec<(To, Down)> {
        if self.ended {
            return Vec::new();
        }
        let before = self.members.len();
        self.members.retain(|s| s.member.host || s.member.here || s.left_at.is_none_or(|t| now - t < RETURN_MS));
        for slot in self.members.iter_mut() {
            while slot.chat.front().is_some_and(|t| now - *t >= CHAT_WINDOW_MS) {
                slot.chat.pop_front();
            }
        }
        if self.members.len() == before {
            return Vec::new();
        }
        self.seq += 1;
        vec![(To::All, Down::View(self.view()))]
    }

    pub fn end(&mut self) -> Vec<(To, Down)> {
        if self.ended {
            return Vec::new();
        }
        self.ended = true;
        self.seq += 1;
        vec![(To::All, Down::End)]
    }
}

/// What the follower asks its own player to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Nothing,
    Play,
    Pause,
    Jump(i64),
    Speed(f32),
}

struct Seen {
    playing: bool,
    at_ms: i64,
    now: i64,
    waiting: bool,
}

#[derive(Clone, Copy)]
struct PendingJump {
    at: i64,
    issued: i64,
    playing: bool,
}

#[derive(Clone, Copy)]
struct Hold {
    seq: u64,
    at: i64,
}

pub struct Follower {
    playback: Option<Playback>,
    /// The last eight round trips: how long each took, and the clock offset it suggested.
    samples: VecDeque<(i64, i64)>,
    /// Host clock minus local clock, from the quickest of those.
    offset: Option<i64>,
    last_jump: Option<i64>,
    speed: f32,
    seen: Option<Seen>,
    pending_play: Option<bool>,
    pending_jump: Option<PendingJump>,
    /// While set, a person's action is with the host: step waits for a newer playback, a refusal or two seconds.
    hold: Option<Hold>,
}

impl Default for Follower {
    fn default() -> Self {
        Self::new()
    }
}

impl Follower {
    pub fn new() -> Self {
        Follower {
            playback: None,
            samples: VecDeque::new(),
            offset: None,
            last_jump: None,
            speed: 1.0,
            seen: None,
            pending_play: None,
            pending_jump: None,
            hold: None,
        }
    }

    /// A reply to Ping `n`, sent at local `sent` and got at local `got`; `host_ms` was the host's clock then.
    pub fn pong(&mut self, _n: u64, sent: i64, got: i64, host_ms: i64) {
        let rtt = (got - sent).max(0);
        let mid = sent + rtt / 2;
        let offset = host_ms - mid;
        if self.samples.len() == SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back((rtt, offset));
        self.offset = self.samples.iter().min_by_key(|(rtt, _)| *rtt).map(|(_, offset)| *offset);
    }

    /// The host's latest word on the playback. An older sequence is ignored.
    pub fn playback(&mut self, p: Playback) {
        if self.playback.as_ref().is_some_and(|old| p.seq < old.seq) {
            return;
        }
        if self.hold.is_some_and(|h| p.seq > h.seq) {
            self.hold = None;
        }
        let old_media = self.playback.as_ref().and_then(|old| old.media.as_ref());
        let media_changed = old_media != p.media.as_ref();
        if media_changed {
            self.last_jump = None;
            self.speed = 1.0;
            self.seen = None;
            self.pending_play = None;
            self.pending_jump = None;
            self.hold = None;
        }
        self.playback = Some(p);
    }

    /// The host said no to the person's action, or the connection let it go: step may put the player back now.
    pub fn refused(&mut self) {
        self.hold = None;
        self.pending_play = None;
        self.pending_jump = None;
    }

    /// What the room is doing now: playing or not, and where it should be, with `nudge_ms` added. None until there is
    /// media and a round trip has set the clock.
    pub fn wanted(&self, now: i64, nudge_ms: i64) -> Option<(bool, i64)> {
        let p = self.playback.as_ref()?;
        p.media.as_ref()?;
        let offset = self.offset?;
        let at = if p.playing { p.at_ms + (now + offset - p.host_ms) } else { p.at_ms };
        Some((p.playing, (at + nudge_ms).max(0)))
    }

    fn may_jump(&self, now: i64) -> bool {
        self.last_jump.is_none_or(|t| now - t >= JUMP_GAP_MS)
    }

    /// Compares the local player with what the room wants and says what to do about it.
    pub fn step(&mut self, now: i64, is_playing: bool, at_ms: i64, waiting: bool, nudge_ms: i64) -> Step {
        if let Some(h) = self.hold {
            if now - h.at < MINE_HOLD_MS {
                return Step::Nothing;
            }
            self.hold = None;
        }
        if waiting {
            return Step::Nothing;
        }
        let Some((want_play, want_at)) = self.wanted(now, nudge_ms) else {
            return Step::Nothing;
        };
        if is_playing != want_play {
            self.pending_play = Some(want_play);
            self.speed = 1.0;
            return if want_play { Step::Play } else { Step::Pause };
        }
        let off = at_ms - want_at;
        let mag = off.abs();
        if mag > JUMP_OVER_MS && self.may_jump(now) {
            self.last_jump = Some(now);
            self.pending_jump = Some(PendingJump { at: want_at, issued: now, playing: want_play });
            return Step::Jump(want_at);
        }
        if !is_playing {
            return Step::Nothing;
        }
        let speed = if mag >= SPEED_OVER_MS {
            if off > 0 { 0.95 } else { 1.05 }
        } else {
            1.0
        };
        if (speed - self.speed).abs() > 0.0001 {
            self.speed = speed;
            Step::Speed(speed)
        } else {
            Step::Nothing
        }
    }

    /// Turns what the person did in their own player into Play or Jump. What the follower asked for, small drift, a
    /// player that is loading and a device that slept are not passed on. `waiting` is the player's own loading flag.
    pub fn mine(&mut self, playing: bool, at_ms: i64, now: i64, waiting: bool) -> Option<Up> {
        let prev = self.seen.replace(Seen { playing, at_ms, now, waiting });
        let Some(prev) = prev else { return None };
        let play_changed = prev.playing != playing;
        let expected = if prev.playing { prev.at_ms + (now - prev.now) } else { prev.at_ms };
        let slept = now - prev.now > SLEEP_MS;
        let stalled = waiting || prev.waiting;
        let seeked = !slept
            && if stalled {
                (at_ms - prev.at_ms).abs() > MINE_DRIFT_MS
            } else {
                (at_ms - expected).abs() > MINE_DRIFT_MS
            };
        let mut own_play = false;
        if let Some(want) = self.pending_play {
            if playing == want {
                own_play = play_changed;
                self.pending_play = None;
            } else if play_changed {
                self.pending_play = None;
            }
        }
        let mut own_jump = false;
        if let Some(pending) = self.pending_jump {
            let want = pending.at + if pending.playing { now - pending.issued } else { 0 };
            if !play_changed && (at_ms - want).abs() <= ECHO_OFF_MS {
                self.pending_jump = None;
                own_jump = true;
            } else if play_changed || seeked {
                self.pending_jump = None;
            }
        }
        let up = if play_changed && !own_play {
            Some(Up::Play { on: playing })
        } else if seeked && !own_jump && !own_play {
            Some(Up::Jump { at_ms })
        } else {
            None
        };
        if up.is_some() {
            self.hold = Some(Hold { seq: self.playback.as_ref().map_or(0, |p| p.seq), at: now });
        }
        up
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Member {
        Member { id: "h".into(), name: "Host".into(), host: true, here: true, has: Has::HostStream, device: "tv".into() }
    }

    fn media(title: &str) -> Media {
        Media {
            kind: Kind::Movie,
            ids: vec![("tmdb".into(), "1".into())],
            title: title.into(),
            year: Some(2020),
            season: None,
            episode: None,
            runtime_ms: 7_200_000,
            channel: None,
        }
    }

    fn room() -> Room {
        Room::new("r1", "1234", host(), 0)
    }

    fn hello(room: &mut Room, id: &str, name: &str, now: i64) {
        let out = room.take(id, Up::Hello { name: name.into(), device: "phone".into() }, now);
        assert!(matches!(out.as_slice(), [(To::All, Down::View(_))]), "{out:?}");
    }

    fn playback(playing: bool, at_ms: i64, host_ms: i64) -> Playback {
        Playback {
            media: Some(media("A film")),
            playing,
            at_ms,
            host_ms,
            seq: 1,
            by: "h".into(),
            what: What::Played,
        }
    }

    fn synced(offset: i64) -> Follower {
        let mut f = Follower::new();
        f.pong(1, 1_000, 1_000, 1_000 + offset);
        f
    }

    #[test]
    fn the_room_holds_eight_with_the_host_and_turns_the_ninth_away() {
        let mut r = room();
        for i in 1..=7 {
            assert_eq!(r.join(&format!("m{i}"), &format!("M{i}"), "phone", 0), Ok(()));
        }
        assert_eq!(r.take("m8", Up::Hello { name: "M8".into(), device: "phone".into() }, 1), [(To::One("m8".into()), Down::No { why: No::Full })]);
        assert_eq!(r.join("m8", "M8", "phone", 1), Err(No::Full));
        assert_eq!(r.view().members.len(), 8);
        r.lost("m1", 10);
        assert_eq!(r.join("m8", "M8", "phone", 20), Err(No::Full), "the gone one keeps their place");
        assert!(matches!(r.tick(60_010).as_slice(), [(To::All, Down::View(_))]));
        assert_eq!(r.join("m8", "M8", "phone", 60_010), Ok(()));
        assert_eq!(r.view().members.len(), 8);
    }

    #[test]
    fn a_member_who_comes_back_within_a_minute_keeps_their_place() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        hello(&mut r, "b", "Bob", 0);
        hello(&mut r, "c", "Cy", 0);
        let out = r.lost("a", 1_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::View(v))] if !v.members[1].here));
        assert_eq!(r.join("a", "Ann again", "laptop", 30_000), Ok(()));
        let v = r.view();
        assert_eq!(v.members[1].id, "a");
        assert!(v.members[1].here);
        assert_eq!((v.members[1].name.as_str(), v.members[1].device.as_str()), ("Ann again", "laptop"));
        r.lost("a", 30_000);
        assert!(r.tick(89_999).is_empty());
        assert_eq!(r.view().members.len(), 4);
        assert!(matches!(r.tick(90_000).as_slice(), [(To::All, Down::View(_))]));
        assert_eq!(r.view().members.len(), 3);
        assert_eq!(r.join("a", "Ann third", "laptop", 90_000), Ok(()));
        assert_eq!(r.view().members.last().unwrap().id, "a", "a new place after the minute");
    }

    #[test]
    fn host_only_lets_the_host_control_playback_and_turns_others_away() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        let out = r.host_plays(media("A film"), true, 0, 1_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.what == What::Started && p.by == "h"));
        let out = r.take("a", Up::Play { on: false }, 1_500);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if !p.playing && p.by == "a" && p.what == What::Paused && p.at_ms == 500));
        let out = r.take("a", Up::Jump { at_ms: 5_000 }, 2_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.at_ms == 5_000 && p.by == "a" && p.what == What::Jumped));
        assert!(matches!(r.set_host_only(true).as_slice(), [(To::All, Down::View(v))] if v.host_only));
        let before = r.view().playback;
        assert_eq!(r.take("a", Up::Play { on: true }, 3_000), [(To::One("a".into()), Down::No { why: No::HostOnly })]);
        assert_eq!(r.take("a", Up::Jump { at_ms: 9_000 }, 3_000), [(To::One("a".into()), Down::No { why: No::HostOnly })]);
        assert_eq!(r.view().playback, before, "a refused command changes nothing");
        let out = r.take("h", Up::Play { on: true }, 3_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.playing && p.by == "h" && p.what == What::Played));
        assert!(matches!(r.set_host_only(false).as_slice(), [(To::All, Down::View(v))] if !v.host_only));
        let out = r.take("a", Up::Play { on: false }, 4_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if !p.playing && p.by == "a"));
    }

    #[test]
    fn host_plays_says_what_changed_and_leaves_the_same_timeline_alone() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        assert_eq!(r.take("a", Up::Play { on: true }, 0), [(To::One("a".into()), Down::No { why: No::Bad })], "nothing to play yet");
        let out = r.host_plays(media("A film"), true, 100, 1_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.what == What::Started && p.seq == 1 && p.at_ms == 100));
        let before = r.view();
        assert!(r.host_plays(media("A film"), true, 600, 1_500).is_empty(), "the same timeline sends nothing");
        let after = r.view();
        assert_eq!((after.seq, after.playback.seq), (before.seq, before.playback.seq));
        assert_eq!(after.playback, before.playback, "view still shows the timeline followers were told");
        let out = r.host_plays(media("A film"), false, 600, 1_500);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.what == What::Paused && p.seq == 2));
        let out = r.host_plays(media("A film"), true, 600, 2_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.what == What::Played && p.seq == 3));
        let out = r.host_plays(media("A film"), true, 5_000, 3_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.what == What::Jumped && p.seq == 4 && p.at_ms == 5_000));
        let out = r.host_plays(media("Another"), true, 0, 4_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.what == What::Changed && p.seq == 5));
        let v = r.view();
        assert_eq!(v.title, "Another");
        assert_eq!(r.join("", "Nobody", "phone", 4_000), Err(No::Bad));
        assert_eq!(r.join("x", "  ", "phone", 4_000), Err(No::Bad));
    }

    #[test]
    fn chat_is_short_and_bursty_and_reactions_are_one_of_six() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        let long = "x".repeat(CHAT_MOST + 1);
        assert_eq!(r.take("a", Up::Chat { text: long }, 0), [(To::One("a".into()), Down::No { why: No::Bad })]);
        assert_eq!(r.take("a", Up::Chat { text: "  ".into() }, 0), [(To::One("a".into()), Down::No { why: No::Bad })]);
        let ok = "x".repeat(CHAT_MOST);
        assert!(matches!(r.take("a", Up::Chat { text: ok }, 0).as_slice(), [(To::All, Down::Chat { from, name, at, .. })] if from == "a" && name == "Ann" && *at == 0));
        for i in 1..=4 {
            assert!(matches!(r.take("a", Up::Chat { text: format!("m{i}") }, i * 100).as_slice(), [(To::All, Down::Chat { .. })]));
        }
        assert_eq!(r.take("a", Up::Chat { text: "six".into() }, 450), [(To::One("a".into()), Down::No { why: No::Bad })]);
        assert!(matches!(r.take("a", Up::Chat { text: "later".into() }, 5_100).as_slice(), [(To::All, Down::Chat { .. })]));
        for what in ["heart", "laugh", "wow", "sad", "clap", "fire"] {
            let out = r.take("a", Up::React { what: what.into() }, 6_000);
            assert!(matches!(out.as_slice(), [(To::All, Down::React { from, name, .. })] if from == "a" && name == "Ann"), "{what}");
        }
        assert_eq!(r.take("a", Up::React { what: "boo".into() }, 6_000), [(To::One("a".into()), Down::No { why: No::Bad })]);
        assert!(matches!(r.take("a", Up::Bye, 7_000).as_slice(), [(To::But(m), Down::View(_))] if m == "a"));
    }

    #[test]
    fn a_ping_gets_the_host_clock_and_an_ended_room_takes_nothing_more() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        let out = r.take("a", Up::Ping { n: 7 }, 12_345);
        assert_eq!(out, [(To::One("a".into()), Down::Pong { n: 7, host_ms: 12_345 })]);
        let out = r.take("a", Up::Has(Has::OtherVersion), 12_346);
        assert!(matches!(out.as_slice(), [(To::All, Down::View(v))] if v.members[1].has == Has::OtherVersion));
        assert_eq!(r.host_plays(media("A film"), true, 0, 12_400).len(), 1);
        assert_eq!(r.end(), [(To::All, Down::End)]);
        assert!(r.end().is_empty(), "ended once");
        assert_eq!(r.take("a", Up::Ping { n: 8 }, 13_000), [(To::One("a".into()), Down::No { why: No::Ended })]);
        assert_eq!(r.take("a", Up::Chat { text: "hi".into() }, 13_000), [(To::One("a".into()), Down::No { why: No::Ended })]);
        assert_eq!(r.take("b", Up::Hello { name: "Bob".into(), device: "phone".into() }, 13_000), [(To::One("b".into()), Down::No { why: No::Ended })]);
        assert_eq!(r.join("b", "Bob", "phone", 13_000), Err(No::Ended));
        assert_eq!(r.host_plays(media("Another"), true, 0, 13_000), [(To::One("h".into()), Down::No { why: No::Ended })]);
        assert!(r.lost("a", 13_000).is_empty());
        assert!(r.tick(13_000).is_empty());
        assert!(r.tick(100_000).is_empty(), "the ended room keeps its state as it was");
    }

    #[test]
    fn a_late_joiner_sees_the_room_as_it_is() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        r.host_plays(media("A film"), true, 1_000, 2_000);
        r.set_host_only(true);
        let out = r.set_sharing(true, 4_000_000, true);
        assert!(matches!(out.as_slice(), [(To::All, Down::View(v))] if v.sharing.on && v.sharing.up_bps == 4_000_000 && v.sharing.fits));
        let out = r.take("late", Up::Hello { name: "Lee".into(), device: "tablet".into() }, 3_000);
        let [(To::All, Down::View(v))] = out.as_slice() else { panic!("{out:?}") };
        assert_eq!((v.id.as_str(), v.title.as_str(), v.code.as_str()), ("r1", "A film", "1234"));
        assert_eq!(v.members.len(), 3);
        assert_eq!(v.members[2].id, "late");
        assert!(v.members[2].here && v.members[2].has == Has::Looking);
        assert_eq!(v.playback.at_ms, 1_000);
        assert_eq!(v.playback.host_ms, 2_000);
        assert!(v.playback.playing && v.host_only);
        assert_eq!(v.seq, r.view().seq);
    }

    #[test]
    fn two_members_pressing_at_once_end_in_one_state_without_an_echo_storm() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        hello(&mut r, "b", "Bob", 0);
        r.host_plays(media("A film"), true, 0, 1_000);
        let out_a = r.take("a", Up::Jump { at_ms: 10_000 }, 2_000);
        let out_b = r.take("b", Up::Jump { at_ms: 20_000 }, 2_000);
        let seq_a = match &out_a[0].1 { Down::Playback(p) => p.seq, _ => panic!("{out_a:?}") };
        let seq_b = match &out_b[0].1 { Down::Playback(p) => p.seq, _ => panic!("{out_b:?}") };
        assert_eq!(seq_b, seq_a + 1, "the host orders the two");
        let view = r.view();
        assert_eq!((view.playback.at_ms, view.playback.by.as_str()), (20_000, "b"));
        assert_eq!(view.seq, r.view().seq, "one state for everyone");
        let mut f = synced(0);
        f.playback(view.playback.clone());
        let mut player = (true, 20_000);
        f.mine(player.0, player.1, 2_000, false);
        assert_eq!(f.step(2_100, player.0, player.1, false, 0), Step::Nothing);
        assert_eq!(f.mine(player.0, player.1 + 100, 2_100, false), None, "being told is never echoed back");
        player.0 = false;
        assert_eq!(f.mine(player.0, player.1 + 100, 2_200, false), Some(Up::Play { on: false }));
    }

    #[test]
    fn messages_and_views_serialise_with_camel_case_names() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        r.host_plays(media("A film"), true, 0, 1_000);
        r.set_host_only(true);
        r.set_sharing(true, 9_000, false);
        let v = serde_json::to_value(r.view()).unwrap();
        assert!(v.get("hostOnly").is_some() && v["playback"].get("atMs").is_some() && v["playback"].get("hostMs").is_some());
        assert_eq!(v["sharing"]["upBps"], 9_000);
        assert_eq!(v["playback"]["media"]["runtimeMs"], 7_200_000);
        assert_eq!(serde_json::to_value(Kind::Episode).unwrap(), "episode");
        assert_eq!(serde_json::to_value(Has::OtherVersion).unwrap(), "other_version");
        assert_eq!(serde_json::to_value(Has::HostStream).unwrap(), "host_stream");
        assert_eq!(serde_json::to_value(No::HostOnly).unwrap(), "host_only");
        assert_eq!(serde_json::to_value(Up::Jump { at_ms: 5 }).unwrap()["jump"]["atMs"], 5);
        assert_eq!(serde_json::to_value(Down::Pong { n: 2, host_ms: 30 }).unwrap()["pong"]["hostMs"], 30);
    }

    #[test]
    fn the_best_of_the_last_eight_round_trips_sets_the_clock() {
        let mut f = Follower::new();
        f.playback(playback(true, 0, 0));
        assert_eq!(f.wanted(0, 0), None, "no clock yet");
        f.pong(1, 1_000, 1_010, 5_100); // rtt 10, offset 4095
        f.pong(2, 2_000, 2_100, 6_000); // rtt 100, offset 3950
        assert_eq!(f.wanted(0, 0), Some((true, 4_095)));
        for i in 0..8i64 {
            let t = 3_000 + i * 1_000;
            f.pong(3 + i as u64, t, t + 60, t + 807); // rtt 60, offset 777: evicts the first two
        }
        assert_eq!(f.wanted(0, 0), Some((true, 777)));
    }

    #[test]
    fn wanted_follows_the_host_clock_and_takes_a_nudge() {
        let mut f = synced(10_000);
        f.playback(playback(true, 500, 10_000));
        assert_eq!(f.wanted(2_000, 0), Some((true, 2_500)));
        assert_eq!(f.wanted(2_000, -50), Some((true, 2_450)));
        f.playback(playback(false, 500, 10_000));
        assert_eq!(f.wanted(99_000, 0), Some((false, 500)));
        let mut none = synced(10_000);
        none.playback(Playback::default());
        assert_eq!(none.wanted(2_000, 0), None);
    }

    #[test]
    fn step_jumps_speeds_or_leaves_a_player_that_is_loading_alone() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.step(10_000, true, 0, true, 0), Step::Nothing, "loading is not chased");
        assert_eq!(f.step(10_000, false, 0, false, 0), Step::Play);
        assert_eq!(f.step(10_000, true, 0, false, 0), Step::Jump(10_000));
        assert_eq!(f.step(11_000, true, 0, false, 0), Step::Speed(1.05), "no second jump within three seconds");
        assert_eq!(f.step(12_999, true, 0, false, 0), Step::Nothing, "already trimming");
        assert_eq!(f.step(13_000, true, 0, false, 0), Step::Jump(13_000));

        let mut g = synced(0);
        g.playback(playback(true, 0, 0));
        assert_eq!(g.step(10_000, true, 9_500, false, 0), Step::Speed(1.05));
        assert_eq!(g.step(10_000, true, 9_500, false, 0), Step::Nothing, "already trimming");
        assert_eq!(g.step(10_000, true, 10_200, false, 0), Step::Speed(0.95));
        assert_eq!(g.step(10_000, true, 10_090, false, 0), Step::Speed(1.0));
        assert_eq!(g.step(10_000, true, 10_090, false, 0), Step::Nothing);

        let mut h = synced(0);
        h.playback(playback(false, 500, 0));
        assert_eq!(h.step(10_000, true, 500, false, 0), Step::Pause);
        assert_eq!(h.step(10_000, false, 500, false, 0), Step::Nothing);
        assert_eq!(h.step(10_000, false, 2_500, false, 0), Step::Jump(500));
    }

    #[test]
    fn mine_reports_the_person_but_never_the_follower() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.mine(true, 0, 0, false), None, "the first look is only the baseline");
        assert_eq!(f.mine(false, 0, 100, false), Some(Up::Play { on: false }));
        assert_eq!(f.mine(false, 0, 200, false), None);
        assert_eq!(f.mine(true, 0, 300, false), Some(Up::Play { on: true }));
        assert_eq!(f.mine(true, 60_000, 400, false), Some(Up::Jump { at_ms: 60_000 }));
        assert_eq!(f.mine(true, 60_100, 500, false), None);

        let mut g = synced(0);
        g.playback(playback(true, 100_000, 0));
        assert_eq!(g.mine(true, 0, 0, false), None);
        let step = g.step(10_000, true, 0, false, 0);
        assert_eq!(step, Step::Jump(110_000));
        assert_eq!(g.mine(true, 110_000, 10_000, false), None, "the follower's own jump is not passed on");
        assert_eq!(g.mine(true, 110_100, 10_100, false), None);

        let mut h = synced(0);
        h.playback(playback(true, 0, 0));
        assert_eq!(h.mine(false, 0, 0, false), None);
        assert_eq!(h.step(100, false, 0, false, 0), Step::Play);
        assert_eq!(h.mine(true, 0, 100, false), None, "the follower's own play is not passed on");
        assert_eq!(h.mine(true, 0, 200, false), None);
        assert_eq!(h.mine(false, 0, 300, false), Some(Up::Play { on: false }), "but the person's pause is");
    }

    #[test]
    fn host_plays_announces_accumulated_slow_playback_drift() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        let first = r.host_plays(media("A film"), true, 0, 0);
        assert!(matches!(first.as_slice(), [(To::All, Down::Playback(_))]));
        let mut f = synced(0);
        f.playback(r.view().playback);
        let mut told = r.view().playback;
        let mut announced = 0;
        for i in 1..=30i64 {
            let now = i * 1_000;
            let at = now - 150 * i;
            let out = r.host_plays(media("A film"), true, at, now);
            if let Some((_, Down::Playback(p))) = out.first() {
                announced += 1;
                assert!(p.what == What::Jumped, "{p:?}");
                told = p.clone();
                f.playback(p.clone());
            }
            assert_eq!(r.view().playback, told, "view shows the told timeline, not a newer anchor");
            let (playing, place) = f.wanted(now, 0).unwrap();
            assert!(playing);
            assert!((place - at).abs() <= 400, "at {now} follower {place} host {at}");
        }
        assert!(announced >= 10, "the slow player was announced {announced} times");
    }

    #[test]
    fn a_persons_pause_waits_for_the_hosts_answer_or_two_seconds() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.mine(true, 0, 0, false), None);
        assert_eq!(f.mine(false, 0, 100, false), Some(Up::Play { on: false }));
        assert_eq!(f.step(200, false, 0, false, 0), Step::Nothing, "does not fight the person");
        assert_eq!(f.step(2_099, false, 0, false, 0), Step::Nothing);
        let mut p = playback(true, 100, 500);
        p.seq = 2;
        f.playback(p);
        assert_eq!(f.step(2_100, false, 0, false, 0), Step::Play, "follows the host's newer playback");

        let mut g = synced(0);
        g.playback(playback(true, 0, 0));
        assert_eq!(g.mine(true, 0, 0, false), None);
        assert_eq!(g.mine(false, 0, 100, false), Some(Up::Play { on: false }));
        assert_eq!(g.step(2_099, false, 0, false, 0), Step::Nothing);
        assert_eq!(g.step(2_100, false, 0, false, 0), Step::Play, "after two seconds it follows the room again");
    }

    #[test]
    fn a_seek_holds_and_refused_puts_the_player_back_where_the_room_is() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.mine(true, 0, 0, false), None);
        assert_eq!(f.mine(true, 50_000, 100, false), Some(Up::Jump { at_ms: 50_000 }));
        assert_eq!(f.step(200, true, 50_000, false, 0), Step::Nothing);
        assert_eq!(f.step(2_099, true, 50_000, false, 0), Step::Nothing);
        f.refused();
        assert_eq!(f.step(2_100, true, 50_000, false, 0), Step::Jump(2_100));

        let mut g = synced(0);
        g.playback(playback(true, 0, 0));
        assert_eq!(g.mine(true, 0, 0, false), None);
        assert_eq!(g.mine(false, 0, 100, false), Some(Up::Play { on: false }));
        assert_eq!(g.step(200, false, 0, false, 0), Step::Nothing);
        g.refused();
        assert_eq!(g.step(200, false, 0, false, 0), Step::Play, "puts a refused pause back");

        let mut h = synced(0);
        h.playback(playback(true, 0, 0));
        assert_eq!(h.mine(true, 0, 0, false), None);
        assert_eq!(h.mine(true, 50_000, 100, false), Some(Up::Jump { at_ms: 50_000 }));
        assert_eq!(h.step(200, true, 50_000, false, 0), Step::Nothing);
        let mut p = playback(true, 1_000, 200);
        p.seq = 2;
        h.playback(p);
        assert_eq!(h.step(300, true, 50_000, false, 0), Step::Jump(1_100), "a newer playback lets it follow again");
    }

    #[test]
    fn mine_ignores_a_player_that_buffers_and_the_first_reading_after() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.mine(true, 0, 0, false), None);
        assert_eq!(f.mine(true, 0, 3_000, true), None);
        assert_eq!(f.mine(true, 0, 6_000, true), None);
        assert_eq!(f.mine(true, 0, 6_100, false), None, "the first reading after waiting");
        assert_eq!(f.mine(true, 100, 6_200, false), None, "then it advances from where it stood");
    }

    #[test]
    fn mine_reports_a_person_seeking_while_the_player_buffers() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.mine(true, 0, 0, false), None);
        assert_eq!(f.mine(true, 0, 3_000, true), None);
        assert_eq!(f.mine(true, 60_000, 3_100, true), Some(Up::Jump { at_ms: 60_000 }));

        let mut g = synced(0);
        g.playback(playback(true, 10_000, 0));
        assert_eq!(g.mine(true, 10_000, 0, false), None);
        assert_eq!(g.mine(true, 10_000, 3_000, true), None);
        assert_eq!(g.mine(true, 2_000, 3_100, true), Some(Up::Jump { at_ms: 2_000 }));
    }

    #[test]
    fn mine_ignores_a_device_that_slept() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.mine(true, 0, 0, false), None);
        assert_eq!(f.mine(true, 0, 20_000, false), None, "a reading more than ten seconds later is no seek");
        assert_eq!(f.mine(true, 100, 20_100, false), None);
    }

    struct Remote {
        id: String,
        skew: i64,
        follower: Follower,
        playing: bool,
        waiting: bool,
        place: f64,
        speed: f32,
        ping_n: u64,
        next_ping: i64,
        sents: Vec<(u64, i64)>,
        up_seed: usize,
        down_seed: usize,
    }

    struct Event {
        at: i64,
        to: usize,
        up: Option<Up>,
        down: Option<Down>,
    }

    fn delay(seed: usize) -> i64 {
        const DELAYS: [i64; 6] = [20, 400, 70, 350, 40, 30];
        DELAYS[seed % DELAYS.len()]
    }

    #[test]
    fn a_simulated_room_of_four_keeps_everyone_within_three_hundred_ms() {
        let mut r = room();
        let mut remotes: Vec<Remote> = [
            ("a", 3 * 3_600_000i64),
            ("b", -7 * 3_600_000i64),
            ("c", 5 * 3_600_000i64 + 123),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (id, skew))| {
            let out = r.take(id, Up::Hello { name: id.to_uppercase(), device: "phone".into() }, 0);
            assert!(matches!(out.as_slice(), [(To::All, Down::View(_))]));
            Remote {
                id: id.into(),
                skew,
                follower: Follower::new(),
                playing: false,
                waiting: false,
                place: 0.0,
                speed: 1.0,
                ping_n: 0,
                next_ping: 0,
                sents: Vec::new(),
                up_seed: i,
                down_seed: i + 2,
            }
        })
        .collect();
        let mut events: Vec<Event> = Vec::new();
        let sent = |events: &mut Vec<Event>, remotes: &mut [Remote], to: To, down: Down, t: i64| {
            for (i, remote) in remotes.iter_mut().enumerate() {
                let go = match &to {
                    To::All => true,
                    To::But(id) => &remote.id != id,
                    To::One(id) => &remote.id == id,
                };
                if go {
                    let at = t + delay(remote.down_seed);
                    remote.down_seed += 1;
                    events.push(Event { at, to: i, up: None, down: Some(down.clone()) });
                }
            }
        };
        let mut started = false;
        let mut lost = false;
        let mut prev_t = 0;
        for t in (0..=11_000).step_by(50) {
            // Players move between looks, at whatever speed the follower last chose.
            if t > 0 {
                let dt = (t - prev_t) as f64;
                for remote in remotes.iter_mut() {
                    if remote.playing && !remote.waiting {
                        remote.place += dt * f64::from(remote.speed);
                    }
                }
            }
            prev_t = t;
            events.sort_by_key(|e| e.at);
            let mut due = Vec::new();
            while events.first().is_some_and(|e| e.at <= t) {
                due.push(events.remove(0));
            }
            for event in due {
                let i = event.to;
                if i >= remotes.len() {
                    continue;
                }
                if let Some(up) = event.up {
                    let from = remotes[i].id.clone();
                    let out = r.take(&from, up, t);
                    for (to, down) in out {
                        sent(&mut events, &mut remotes, to, down, t);
                    }
                } else if let Some(down) = event.down {
                    match down {
                        Down::Playback(p) => remotes[i].follower.playback(p),
                        Down::View(v) => remotes[i].follower.playback(v.playback),
                        Down::Pong { n, host_ms } => {
                            let remote = &mut remotes[i];
                            if let Some(at) = remote.sents.iter().position(|(want, _)| *want == n) {
                                let (_, one_sent) = remote.sents.remove(at);
                                let got = t + remote.skew;
                                remote.follower.pong(n, one_sent, got, host_ms);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if t == 1_000 && !started {
                started = true;
                let out = r.host_plays(media("A film"), true, 0, t);
                for (to, down) in out {
                    sent(&mut events, &mut remotes, to, down, t);
                }
            }
            if t == 4_000 && !lost {
                lost = true;
                let remote = &mut remotes[1];
                remote.place = (remote.place - 2_000.0).max(0.0);
            }
            for i in 0..remotes.len() {
                if t >= remotes[i].next_ping {
                    let remote = &mut remotes[i];
                    remote.next_ping = t + 200;
                    remote.ping_n += 1;
                    let n = remote.ping_n;
                    let one_sent = t + remote.skew;
                    remote.sents.push((n, one_sent));
                    let at = t + delay(remote.up_seed);
                    remote.up_seed += 1;
                    events.push(Event { at, to: i, up: Some(Up::Ping { n }), down: None });
                }
                let remote = &mut remotes[i];
                let now = t + remote.skew;
                let (is_playing, at_ms, waiting) = (remote.playing, remote.place.round() as i64, remote.waiting);
                let step = remote.follower.step(now, is_playing, at_ms, waiting, 0);
                match step {
                    Step::Nothing => {}
                    Step::Play => {
                        remote.playing = true;
                        remote.speed = 1.0;
                    }
                    Step::Pause => {
                        remote.playing = false;
                        remote.speed = 1.0;
                    }
                    Step::Jump(at) => remote.place = at as f64,
                    Step::Speed(s) => remote.speed = s,
                }
                let (is_playing, at_ms, waiting) = (remote.playing, remote.place.round() as i64, remote.waiting);
                if let Some(up) = remote.follower.mine(is_playing, at_ms, now, waiting) {
                    let at = t + delay(remote.up_seed);
                    remote.up_seed += 1;
                    events.push(Event { at, to: i, up: Some(up), down: None });
                }
            }
        }
        let host_place = 11_000 - 1_000;
        assert!(r.view().playback.playing);
        for remote in &remotes {
            let off = (remote.place.round() as i64 - host_place).abs();
            assert!(off <= 300, "{} is {off} ms off at {:.0}", remote.id, remote.place);
        }
        assert!(remotes.iter().all(|remote| !remote.sents.is_empty() || remote.ping_n > 0), "everyone kept measuring the clock");
    }

    fn delay_slow(seed: usize) -> i64 {
        const DELAYS: [i64; 6] = [40, 300, 80, 260, 50, 180];
        DELAYS[seed % DELAYS.len()]
    }

    #[test]
    fn a_five_minute_room_with_stalls_and_a_person_stays_steady_with_few_messages() {
        let mut r = room();
        let mut remotes: Vec<Remote> = [("a", 4 * 3_600_000i64), ("b", -6 * 3_600_000i64)]
            .into_iter()
            .enumerate()
            .map(|(i, (id, skew))| {
                let out = r.take(id, Up::Hello { name: id.to_uppercase(), device: "phone".into() }, 0);
                assert!(matches!(out.as_slice(), [(To::All, Down::View(_))]));
                Remote {
                    id: id.into(),
                    skew,
                    follower: Follower::new(),
                    playing: false,
                    waiting: false,
                    place: 0.0,
                    speed: 1.0,
                    ping_n: 0,
                    next_ping: 0,
                    sents: Vec::new(),
                    up_seed: i,
                    down_seed: i + 2,
                }
            })
            .collect();
        let mut events: Vec<Event> = Vec::new();
        let mut messages = 0usize;
        let sent = |events: &mut Vec<Event>, remotes: &mut [Remote], messages: &mut usize, to: To, down: Down, t: i64| {
            for (i, remote) in remotes.iter_mut().enumerate() {
                let go = match &to {
                    To::All => true,
                    To::But(id) => &remote.id != id,
                    To::One(id) => &remote.id == id,
                };
                if go {
                    let at = t + delay_slow(remote.down_seed);
                    remote.down_seed += 1;
                    *messages += 1;
                    events.push(Event { at, to: i, up: None, down: Some(down.clone()) });
                }
            }
        };
        let mut started = false;
        let (mut paused, mut sought, mut resumed) = (false, false, false);
        let mut prev_t = 0;
        for t in (0..=300_000).step_by(100) {
            remotes[0].waiting = (60_000..64_000).contains(&t) || (200_000..202_000).contains(&t);
            remotes[1].waiting = (25_000..28_000).contains(&t);
            if t > 0 {
                let dt = (t - prev_t) as f64;
                for remote in remotes.iter_mut() {
                    if remote.playing && !remote.waiting {
                        remote.place += dt * f64::from(remote.speed);
                    }
                }
            }
            prev_t = t;
            events.sort_by_key(|e| e.at);
            let mut due = Vec::new();
            while events.first().is_some_and(|e| e.at <= t) {
                due.push(events.remove(0));
            }
            for event in due {
                let i = event.to;
                if i >= remotes.len() {
                    continue;
                }
                if let Some(up) = event.up {
                    let from = remotes[i].id.clone();
                    let out = r.take(&from, up, t);
                    for (to, down) in out {
                        sent(&mut events, &mut remotes, &mut messages, to, down, t);
                    }
                } else if let Some(down) = event.down {
                    match down {
                        Down::Playback(p) => remotes[i].follower.playback(p),
                        Down::View(v) => remotes[i].follower.playback(v.playback),
                        Down::Pong { n, host_ms } => {
                            let remote = &mut remotes[i];
                            if let Some(at) = remote.sents.iter().position(|(want, _)| *want == n) {
                                let (_, one_sent) = remote.sents.remove(at);
                                let got = t + remote.skew;
                                remote.follower.pong(n, one_sent, got, host_ms);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if t == 2_000 && !started {
                started = true;
                let out = r.host_plays(media("A film"), true, 0, t);
                for (to, down) in out {
                    sent(&mut events, &mut remotes, &mut messages, to, down, t);
                }
            }
            if t == 80_000 && !paused {
                paused = true;
                let now = t + remotes[0].skew;
                remotes[0].playing = false;
                let at = remotes[0].place.round() as i64;
                let up = remotes[0].follower.mine(false, at, now, false);
                assert!(matches!(&up, Some(Up::Play { on: false })), "{up:?}");
                let at_net = t + delay_slow(remotes[0].up_seed);
                remotes[0].up_seed += 1;
                messages += 1;
                events.push(Event { at: at_net, to: 0, up, down: None });
            }
            if t == 120_000 && !sought {
                sought = true;
                remotes[0].place = 90_000.0;
                let now = t + remotes[0].skew;
                let up = remotes[0].follower.mine(false, 90_000, now, false);
                assert!(matches!(&up, Some(Up::Jump { at_ms: 90_000 })), "{up:?}");
                let at_net = t + delay_slow(remotes[0].up_seed);
                remotes[0].up_seed += 1;
                messages += 1;
                events.push(Event { at: at_net, to: 0, up, down: None });
            }
            if t == 160_000 && !resumed {
                resumed = true;
                remotes[0].playing = true;
                let now = t + remotes[0].skew;
                let at = remotes[0].place.round() as i64;
                let up = remotes[0].follower.mine(true, at, now, false);
                assert!(matches!(&up, Some(Up::Play { on: true })), "{up:?}");
                let at_net = t + delay_slow(remotes[0].up_seed);
                remotes[0].up_seed += 1;
                messages += 1;
                events.push(Event { at: at_net, to: 0, up, down: None });
            }
            for i in 0..remotes.len() {
                if t >= remotes[i].next_ping {
                    let remote = &mut remotes[i];
                    remote.next_ping = t + 2_000;
                    remote.ping_n += 1;
                    let n = remote.ping_n;
                    let one_sent = t + remote.skew;
                    remote.sents.push((n, one_sent));
                    let at = t + delay_slow(remote.up_seed);
                    remote.up_seed += 1;
                    messages += 1;
                    events.push(Event { at, to: i, up: Some(Up::Ping { n }), down: None });
                }
                let remote = &mut remotes[i];
                let now = t + remote.skew;
                let (is_playing, at_ms, waiting) = (remote.playing, remote.place.round() as i64, remote.waiting);
                let step = remote.follower.step(now, is_playing, at_ms, waiting, 0);
                match step {
                    Step::Nothing => {}
                    Step::Play => {
                        remote.playing = true;
                        remote.speed = 1.0;
                    }
                    Step::Pause => {
                        remote.playing = false;
                        remote.speed = 1.0;
                    }
                    Step::Jump(at) => remote.place = at as f64,
                    Step::Speed(s) => remote.speed = s,
                }
                let (is_playing, at_ms, waiting) = (remote.playing, remote.place.round() as i64, remote.waiting);
                if let Some(up) = remote.follower.mine(is_playing, at_ms, now, waiting) {
                    let at = t + delay_slow(remote.up_seed);
                    remote.up_seed += 1;
                    messages += 1;
                    events.push(Event { at, to: i, up: Some(up), down: None });
                }
            }
        }
        let view = r.view();
        assert!(view.playback.playing);
        let host_at = view.playback.at_ms + (300_000 - view.playback.host_ms);
        for remote in &remotes {
            let off = (remote.place.round() as i64 - host_at).abs();
            assert!(off <= 1_500, "{} is {off} ms off at {:.0}", remote.id, remote.place);
        }
        assert!(messages < 1_000, "{messages} messages in five minutes is not small");
    }
}
