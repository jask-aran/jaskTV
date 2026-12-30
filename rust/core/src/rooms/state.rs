//! Watch together, the part that only decides: the host's room and the follower that chases it. No clock, thread or
//! connection lives here: every time is milliseconds of each side's steady clock, and the host's app sends what these
//! methods return. A member's own player is only ever asked to play, pause, seek or change pace. What the person asked
//! for is told with `asked_play` and `asked_jump`; reading the player (`step`) never makes a message, so nothing echoes.
//!
//! The host orders everything. Members are joined with `join` (or a Hello), and `take` turns what one sends into the
//! messages to pass on. A room holds eight with the host; a member who drops keeps their seat for a minute. Chat and
//! reactions pass through and are never kept. A follower measures the host's clock with the best of its last eight
//! round trips, then jumps over a second and a half, trims 120 to 1500 ms at 5%, and leaves smaller drift alone. Every
//! position is held to 0 up to the runtime (48 hours when that is unknown or the title is live).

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
/// How many other control messages a member may send in one window, so availability and playback can't flood a queue.
const ACT_BURST: usize = 16;
const ACT_WINDOW_MS: i64 = 5_000;
/// Off by more than this, the follower seeks; from the lower figure up to it, it trims speed; below, it runs at 1.0.
const JUMP_OVER_MS: i64 = 1_500;
const SPEED_OVER_MS: i64 = 120;
/// No second seek until this long after the last one.
const JUMP_GAP_MS: i64 = 3_000;
/// How many round trips the clock estimate keeps.
const SAMPLES: usize = 8;
/// Leaving out a small difference when the host says the same timeline again.
const SAME_TIMELINE_MS: i64 = 200;
/// After a person's action is sent, the follower holds back this long while the host answers.
const HOLD_MS: i64 = 2_000;
/// The furthest a position may be when the runtime is unknown or the title is live.
const UNKNOWN_END_MS: i64 = 48 * 3_600_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Movie,
    Episode,
    Live,
}

#[cfg(test)]
thread_local! { static MEDIA_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[derive(Debug, PartialEq, Serialize, Deserialize)]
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

impl Clone for Media {
    fn clone(&self) -> Self {
        #[cfg(test)]
        MEDIA_CLONES.with(|c| c.set(c.get() + 1));
        Media {
            kind: self.kind,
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

/// The furthest a position may be: the runtime, or 48 hours when that is unknown or the title is live.
impl Media {
    /// What makes this the same item wherever it is played: its kind, ids, season, episode and channel, never its title.
    pub fn identity(&self) -> String {
        let mut ids: Vec<(&str, &str)> = self.ids.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        ids.sort_unstable();
        let ids = ids.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",");
        let season = self.season.map(|n| n.to_string()).unwrap_or_default();
        let episode = self.episode.map(|n| n.to_string()).unwrap_or_default();
        format!("{:?}|{ids}|{season}|{episode}|{}", self.kind, self.channel.as_deref().unwrap_or(""))
    }
}

fn limit(media: Option<&Media>) -> i64 {
    media.filter(|m| m.kind != Kind::Live && m.runtime_ms > 0).map_or(UNKNOWN_END_MS, |m| m.runtime_ms.min(UNKNOWN_END_MS))
}

fn clamp(media: Option<&Media>, at: i64) -> i64 {
    at.clamp(0, limit(media))
}

/// Where a playback is at `now`, on the clock it was made with.
fn project(p: &Playback, now: i64) -> i64 {
    let at = if p.playing { p.at_ms.saturating_add(now.saturating_sub(p.host_ms)) } else { p.at_ms };
    clamp(p.media.as_ref(), at)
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
    /// What a guest presents to the host for the item alive now; gone when sharing ends or the item changes.
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default)]
    pub item: Option<String>,
    #[serde(default)]
    pub generation: u64,
}

impl Default for Sharing {
    fn default() -> Self {
        Sharing { on: false, up_bps: 0, fits: true, ticket: None, item: None, generation: 0 }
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
    /// Times of recent availability, reaction and playback messages, to keep each member to a burst.
    acts: VecDeque<i64>,
}

pub struct Room {
    id: String,
    code: String,
    members: Vec<Slot>,
    playback: Playback,
    host_only: bool,
    sharing: Sharing,
    seq: u64,
    /// Bumped whenever the media itself changes, so a grant made for the old playback cannot outlive it.
    media_gen: u64,
    ended: bool,
    /// Seats were dropped by a join since the last tick, so the next tick tells everyone.
    dirty: bool,
}

impl Room {
    pub fn new(id: &str, code: &str, mut host: Member, now: i64) -> Self {
        host.host = true;
        host.here = true;
        let playback = Playback { host_ms: now, by: host.id.clone(), ..Playback::default() };
        Room {
            id: id.into(),
            code: code.into(),
            members: vec![Slot { member: host, left_at: None, chat: VecDeque::new(), acts: VecDeque::new() }],
            playback,
            host_only: false,
            sharing: Sharing::default(),
            seq: 0,
            media_gen: 0,
            ended: false,
            dirty: false,
        }
    }

    /// The playback generation of the media: changes exactly when the room starts playing a different item or copy.
    pub fn media_generation(&self) -> u64 {
        self.media_gen
    }

    fn host_id(&self) -> &str {
        self.members.iter().find(|s| s.member.host).map_or("", |s| s.member.id.as_str())
    }

    /// Where the playback is at `now`, on the host's clock.
    fn position_at(&self, now: i64) -> i64 {
        project(&self.playback, now)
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
        self.expire(now);
        if let Some(pos) = self.members.iter().position(|s| s.member.id == id) {
            let slot = &mut self.members[pos];
            let changed = !slot.member.here || slot.member.name != name || slot.member.device != device;
            if !slot.member.here {
                slot.member.here = true;
                slot.left_at = None;
                if !slot.member.host {
                    slot.member.has = Has::Looking;
                }
            }
            (slot.member.name, slot.member.device) = (name.into(), device.into());
            if changed {
                self.seq += 1;
            }
            return Ok(());
        }
        if self.members.len() >= MOST_MEMBERS {
            return Err(No::Full);
        }
        self.members.push(Slot {
            member: Member { id: id.into(), name: name.into(), host: false, here: true, has: Has::Looking, device: device.into() },
            left_at: None,
            chat: VecDeque::new(),
            acts: VecDeque::new(),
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
        if matches!(up, Up::Has(_) | Up::React { .. } | Up::Play { .. } | Up::Jump { .. }) {
            let slot = &mut self.members[pos];
            while slot.acts.front().is_some_and(|t| now.saturating_sub(*t) >= ACT_WINDOW_MS) {
                slot.acts.pop_front();
            }
            if slot.acts.len() >= ACT_BURST {
                return vec![(To::One(from.into()), Down::No { why: No::Bad })];
            }
            slot.acts.push_back(now);
        }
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
                    while slot.chat.front().is_some_and(|t| now.saturating_sub(*t) >= CHAT_WINDOW_MS) {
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
                let at_ms = clamp(self.playback.media.as_ref(), at_ms);
                self.set_playback(from, playing, at_ms, now, What::Jumped);
                vec![(To::All, Down::Playback(self.playback.clone()))]
            }
        }
    }

    fn set_playback(&mut self, by: &str, playing: bool, at_ms: i64, now: i64, what: What) {
        self.playback.playing = playing;
        self.playback.at_ms = at_ms;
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
        let at_ms = clamp(Some(&media), at_ms);
        let same_media = self.playback.media.as_ref() == Some(&media);
        // Compare with the timeline followers were last told, not the last report: a slow player's small losses add up.
        let was_at = project(&self.playback, now);
        let what = if !same_media {
            Some(if self.playback.media.is_none() { What::Started } else { What::Changed })
        } else if self.playback.playing != playing {
            Some(if playing { What::Played } else { What::Paused })
        } else if (at_ms - was_at).abs() <= SAME_TIMELINE_MS {
            None
        } else {
            Some(What::Jumped)
        };
        let Some(what) = what else {
            return Vec::new();
        };
        let seq = self.playback.seq + 1;
        let by = self.host_id().to_string();
        self.playback = Playback { media: Some(media), playing, at_ms, host_ms: now, seq, by, what };
        self.seq += 1;
        let mut out = vec![(To::All, Down::Playback(self.playback.clone()))];
        if !same_media {
            self.media_gen = self.media_gen.wrapping_add(1);
            // Sending the host's stream belongs to the item that played when it was turned on; another item turns it off.
            self.sharing = Sharing::default();
            // What anyone had of the last title says nothing of this one.
            for s in self.members.iter_mut() {
                s.member.has = if s.member.host { Has::Own } else { Has::Looking };
            }
            out.push((To::All, Down::View(self.view())));
        }
        out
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
        self.set_sharing_with(on, up_bps, fits, None, None, self.media_gen)
    }

    /// Sets sharing as the host asked, with the ticket and item identity guests need to open the transport.
    pub fn set_sharing_with(&mut self, on: bool, up_bps: u64, fits: bool, ticket: Option<&str>, item: Option<&str>, generation: u64) -> Vec<(To, Down)> {
        if self.ended {
            return Vec::new();
        }
        let sharing = Sharing { on, up_bps, fits, ticket: if on { ticket.map(str::to_string) } else { None }, item: if on { item.map(str::to_string) } else { None }, generation: if on { generation } else { 0 } };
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
        self.seq += 1;
        vec![(To::All, Down::View(self.view()))]
    }

    /// Removes those whose minute has passed. Chat times stay with the seat, so coming back does not clear them.
    fn expire(&mut self, now: i64) {
        let before = self.members.len();
        self.members.retain(|s| s.member.host || s.member.here || s.left_at.is_none_or(|t| now.saturating_sub(t) < RETURN_MS));
        if self.members.len() != before {
            self.seq += 1;
            self.dirty = true;
        }
    }

    /// Removes those whose minute has passed, and forgets chat times that no longer count.
    pub fn tick(&mut self, now: i64) -> Vec<(To, Down)> {
        if self.ended {
            return Vec::new();
        }
        self.expire(now);
        for slot in self.members.iter_mut() {
            while slot.chat.front().is_some_and(|t| now.saturating_sub(*t) >= CHAT_WINDOW_MS) {
                slot.chat.pop_front();
            }
        }
        if !std::mem::take(&mut self.dirty) {
            return Vec::new();
        }
        vec![(To::All, Down::View(self.view()))]
    }

    pub fn end(&mut self) -> Vec<(To, Down)> {
        if self.ended {
            return Vec::new();
        }
        self.ended = true;
        self.sharing = Sharing::default();
        self.seq += 1;
        vec![(To::All, Down::End)]
    }
}

/// What the follower asks its own player to do. `step` may ask for several at once: a Play or Pause that also
/// puts the pace back to normal comes with its Speed(1.0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Play,
    Pause,
    Jump(i64),
    Speed(f32),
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
    /// When the last seek was asked for, and the playback it chased.
    last_jump: Option<(i64, u64)>,
    /// The pace last asked of the player.
    speed: f32,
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
        Follower { playback: None, samples: VecDeque::new(), offset: None, last_jump: None, speed: 1.0, hold: None }
    }

    /// A reply to Ping `n`, sent at local `sent` and got at local `got`; `host_ms` was the host's clock then.
    pub fn pong(&mut self, _n: u64, sent: i64, got: i64, host_ms: i64) {
        let rtt = got.saturating_sub(sent).max(0);
        let mid = sent.saturating_add(rtt / 2);
        let offset = host_ms.saturating_sub(mid);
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
        if old_media != p.media.as_ref() {
            // A new title starts at normal pace.
            self.last_jump = None;
            self.speed = 1.0;
            self.hold = None;
        }
        self.playback = Some(p);
    }

    /// The host said no to the person's play, pause or seek, or the connection let it go: step may put the player
    /// back now. A No to a chat or a reaction is not this: call it only when such an action is waiting.
    pub fn refused(&mut self) {
        self.hold = None;
    }

    fn hold_from(&mut self, now: i64) {
        self.hold = Some(Hold { seq: self.playback.as_ref().map_or(0, |p| p.seq), at: now });
    }

    /// The person pressed play (`on`) or pause in their own player. Send what comes back to the host; step then
    /// leaves the player alone until the host answers, refuses, or two seconds pass.
    pub fn asked_play(&mut self, on: bool, now: i64) -> Up {
        self.hold_from(now);
        Up::Play { on }
    }

    /// The person moved to `at_ms` in their own player. The position is held to the title's length.
    pub fn asked_jump(&mut self, at_ms: i64, now: i64) -> Up {
        self.hold_from(now);
        Up::Jump { at_ms: clamp(self.playback.as_ref().and_then(|p| p.media.as_ref()), at_ms) }
    }

    /// What the room is doing now: playing or not, and where it should be, with `nudge_ms` added. None until there is
    /// media and a round trip has set the clock.
    pub fn wanted(&self, now: i64, nudge_ms: i64) -> Option<(bool, i64)> {
        let p = self.playback.as_ref()?;
        p.media.as_ref()?;
        let offset = self.offset?;
        let at = project(p, now.saturating_add(offset)).saturating_add(nudge_ms);
        Some((p.playing, clamp(p.media.as_ref(), at)))
    }

    /// As [`Self::wanted`], but a player waiting for more of its stream is left alone as [`Self::step`] does:
    /// no target is chased until it has landed.
    pub fn wanted_while(&self, now: i64, nudge_ms: i64, waiting: bool) -> Option<(bool, i64)> {
        if waiting { None } else { self.wanted(now, nudge_ms) }
    }

    /// A seek is allowed three seconds after the last, or at once for a newer word from the host.
    fn may_jump(&self, now: i64) -> bool {
        let seq = self.playback.as_ref().map_or(0, |p| p.seq);
        self.last_jump.is_none_or(|(t, s)| seq > s || now.saturating_sub(t) >= JUMP_GAP_MS)
    }

    /// Compares the local player with what the room wants and says what to do about it, often nothing. It never
    /// makes a message for the host: only `asked_play` and `asked_jump` do. `waiting` is the player's own loading flag.
    pub fn step(&mut self, now: i64, is_playing: bool, at_ms: i64, waiting: bool, nudge_ms: i64) -> Vec<Step> {
        if let Some(h) = self.hold {
            if now.saturating_sub(h.at) < HOLD_MS {
                return Vec::new();
            }
            self.hold = None;
        }
        if waiting {
            return Vec::new();
        }
        let Some((want_play, want_at)) = self.wanted(now, nudge_ms) else {
            return Vec::new();
        };
        if is_playing != want_play {
            let mut out = vec![if want_play { Step::Play } else { Step::Pause }];
            if (self.speed - 1.0).abs() > 0.0001 {
                self.speed = 1.0;
                out.push(Step::Speed(1.0));
            }
            return out;
        }
        let mag = at_ms.saturating_sub(want_at).saturating_abs();
        if mag > JUMP_OVER_MS {
            // Too far for a trim; a seek is under way or not yet allowed.
            if !self.may_jump(now) {
                return Vec::new();
            }
            self.last_jump = Some((now, self.playback.as_ref().map_or(0, |p| p.seq)));
            return vec![Step::Jump(want_at)];
        }
        if !is_playing {
            return Vec::new();
        }
        let speed = if mag >= SPEED_OVER_MS {
            if at_ms > want_at { 0.95 } else { 1.05 }
        } else {
            1.0
        };
        if (speed - self.speed).abs() > 0.0001 {
            self.speed = speed;
            vec![Step::Speed(speed)]
        } else {
            Vec::new()
        }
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
        assert_eq!(r.join("m8", "M8", "phone", 60_009), Err(No::Full), "a place is kept until the minute is over");
        assert_eq!(r.join("m8", "M8", "phone", 60_010), Ok(()), "an expired place is free without a tick");
        let v = r.view();
        assert_eq!(v.members.len(), 8);
        assert!(v.members.iter().all(|m| m.id != "m1") && v.members.iter().any(|m| m.id == "m8"));
        assert!(matches!(r.tick(60_011).as_slice(), [(To::All, Down::View(_))]), "the next tick still tells everyone");
        assert!(r.tick(60_012).is_empty());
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
        assert!(matches!(out.first(), Some((To::All, Down::Playback(p))) if p.what == What::Started && p.by == "h"));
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
        assert!(matches!(out.first(), Some((To::All, Down::Playback(p))) if p.what == What::Started && p.seq == 1 && p.at_ms == 100));
        assert!(matches!(out.get(1), Some((To::All, Down::View(_)))), "a new title comes with the members as they now are");
        assert_eq!(out.len(), 2);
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
        assert!(matches!(out.first(), Some((To::All, Down::Playback(p))) if p.what == What::Changed && p.seq == 5));
        let v = r.view();
        assert_eq!(v.title, "Another");
        assert_eq!(r.join("", "Nobody", "phone", 4_000), Err(No::Bad));
        assert_eq!(r.join("x", "  ", "phone", 4_000), Err(No::Bad));
    }

    #[test]
    fn reporting_the_same_timeline_copies_no_media_or_playback() {
        let mut r = room();
        assert!(matches!(r.host_plays(media("A film"), true, 0, 0).first(), Some((To::All, Down::Playback(_)))));
        MEDIA_CLONES.with(|c| c.set(0));
        for i in 1..=60 {
            let at = i * 50;
            assert!(r.host_plays(media("A film"), true, at, at).is_empty(), "the same timeline sends nothing");
        }
        assert_eq!(MEDIA_CLONES.with(|c| c.get()), 0, "an unchanged host report copied the playback and its media");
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
        assert_eq!(r.host_plays(media("A film"), true, 0, 12_400).len(), 2);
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
    fn host_plays_announces_accumulated_slow_playback_drift() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        let first = r.host_plays(media("A film"), true, 0, 0);
        assert!(matches!(first.first(), Some((To::All, Down::Playback(_)))));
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
    fn a_member_who_drops_and_returns_keeps_their_chat_count() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        for i in 0..5 {
            assert!(matches!(r.take("a", Up::Chat { text: "hi".into() }, i * 100).as_slice(), [(To::All, Down::Chat { .. })]));
        }
        r.lost("a", 450);
        assert_eq!(r.join("a", "Ann", "phone", 500), Ok(()));
        assert_eq!(r.take("a", Up::Chat { text: "six".into() }, 501), [(To::One("a".into()), Down::No { why: No::Bad })]);
        assert!(matches!(r.take("a", Up::Chat { text: "later".into() }, 5_000).as_slice(), [(To::All, Down::Chat { .. })]), "the window still ends");
    }

    #[test]
    fn positions_are_held_to_the_runtime_with_no_overflow() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        assert!(r.host_plays(media("A film"), true, 0, 0).len() == 2);
        let out = r.take("a", Up::Jump { at_ms: i64::MAX }, 1_000);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.at_ms == 7_200_000), "{out:?}");
        let out = r.take("a", Up::Play { on: false }, 1_001);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.at_ms == 7_200_000 && !p.playing), "{out:?}");
        let out = r.take("a", Up::Jump { at_ms: i64::MIN }, 1_002);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.at_ms == 0), "{out:?}");
        let out = r.host_plays(media("A film"), true, i64::MAX, i64::MAX);
        assert!(matches!(out.first(), Some((To::All, Down::Playback(p))) if p.at_ms == 7_200_000), "{out:?}");
        let _ = r.take("a", Up::Play { on: false }, i64::MAX);
        let _ = r.take("a", Up::Play { on: true }, i64::MIN);
        let mut live = media("Live");
        live.kind = Kind::Live;
        live.runtime_ms = 0;
        r.host_plays(live, true, 0, 5_000);
        let out = r.take("a", Up::Jump { at_ms: i64::MAX }, 5_001);
        assert!(matches!(out.as_slice(), [(To::All, Down::Playback(p))] if p.at_ms == 48 * 3_600_000), "{out:?}");

        let mut f = synced(0);
        f.playback(playback(true, i64::MAX, i64::MIN));
        assert_eq!(f.wanted(i64::MAX, i64::MAX), Some((true, 7_200_000)));
        assert!(f.step(i64::MAX, false, i64::MIN, false, i64::MIN).len() <= 2);
        f.pong(1, i64::MIN, i64::MAX, i64::MAX);
        assert_eq!(f.asked_jump(i64::MAX, 0), Up::Jump { at_ms: 7_200_000 });
        assert_eq!(f.asked_jump(-5, 0), Up::Jump { at_ms: 0 });
        assert_eq!(Follower::new().asked_jump(i64::MAX, 0), Up::Jump { at_ms: 48 * 3_600_000 });
    }

    #[test]
    fn a_new_title_asks_every_guest_again() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        r.host_plays(media("Film A"), true, 0, 100);
        r.take("a", Up::Has(Has::Own), 200);
        assert_eq!(r.view().members[1].has, Has::Own);
        let out = r.host_plays(media("Film B"), true, 0, 300);
        let [(To::All, Down::Playback(p)), (To::All, Down::View(v))] = out.as_slice() else { panic!("{out:?}") };
        assert_eq!(v.playback, *p);
        assert_eq!((v.members[0].has, v.members[1].has), (Has::Own, Has::Looking));
        hello(&mut r, "b", "Lee", 400);
        assert_eq!(r.view().members[2].has, Has::Looking);
        r.take("a", Up::Has(Has::HostStream), 500);
        assert!(r.host_plays(media("Film B"), true, 300, 600).is_empty(), "the same title keeps what they said");
        assert_eq!(r.view().members[1].has, Has::HostStream);
    }

    const NONE: [Step; 0] = [];

    #[test]
    fn step_jumps_speeds_or_leaves_a_player_that_is_loading_alone() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.step(10_000, true, 0, true, 0), NONE, "loading is not chased");
        assert_eq!(f.step(10_000, false, 0, false, 0), [Step::Play]);
        assert_eq!(f.step(10_000, true, 0, false, 0), [Step::Jump(10_000)]);
        assert_eq!(f.step(11_000, true, 0, false, 0), NONE, "no second jump within three seconds, and no trim for a gap that big");
        assert_eq!(f.step(12_999, true, 0, false, 0), NONE);
        assert_eq!(f.step(13_000, true, 0, false, 0), [Step::Jump(13_000)]);
        let mut newer = playback(true, 50_000, 13_000);
        newer.seq = 2;
        f.playback(newer);
        assert_eq!(f.step(13_100, true, 13_000, false, 0), [Step::Jump(50_100)], "a newer word from the host may re-aim at once");

        let mut g = synced(0);
        g.playback(playback(true, 0, 0));
        assert_eq!(g.step(10_000, true, 9_500, false, 0), [Step::Speed(1.05)]);
        assert_eq!(g.step(10_000, true, 9_500, false, 0), NONE, "already trimming");
        assert_eq!(g.step(10_000, true, 10_200, false, 0), [Step::Speed(0.95)]);
        assert_eq!(g.step(10_000, true, 10_090, false, 0), [Step::Speed(1.0)]);
        assert_eq!(g.step(10_000, true, 10_090, false, 0), NONE);

        let mut h = synced(0);
        h.playback(playback(false, 500, 0));
        assert_eq!(h.step(10_000, true, 500, false, 0), [Step::Pause]);
        assert_eq!(h.step(10_000, false, 500, false, 0), NONE);
        assert_eq!(h.step(10_000, false, 2_500, false, 0), [Step::Jump(500)]);
    }

    #[test]
    fn play_and_pause_put_the_pace_back_and_say_so() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.step(10_000, true, 9_500, false, 0), [Step::Speed(1.05)]);
        let mut p = playback(false, 10_000, 10_000);
        p.seq = 2;
        f.playback(p);
        assert_eq!(f.step(10_000, true, 9_500, false, 0), [Step::Pause, Step::Speed(1.0)], "the player was trimmed, so it is told");
        let mut p = playback(true, 10_000, 10_000);
        p.seq = 3;
        f.playback(p);
        assert_eq!(f.step(10_000, false, 10_000, false, 0), [Step::Play], "already at normal pace");
        assert_eq!(f.step(10_000, true, 10_000, false, 0), NONE, "nothing left to correct");
    }

    #[test]
    fn reading_the_player_never_makes_a_message_and_what_the_person_asked_is_told() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        // A player that buffers, jumps about or reports a different play flag is only ever answered with Steps.
        let _: Vec<Step> = f.step(100, false, 60_000, true, 0);
        let _: Vec<Step> = f.step(200, false, 0, false, 0);
        assert_eq!(f.asked_play(false, 300), Up::Play { on: false });
        assert_eq!(f.asked_jump(60_000, 310), Up::Jump { at_ms: 60_000 });
        // Asked while the player is buffering: still told as asked, and not turned into the other kind.
        assert_eq!(f.asked_play(true, 320), Up::Play { on: true });
    }

    #[test]
    fn a_persons_pause_waits_for_the_hosts_answer_or_two_seconds() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.asked_play(false, 100), Up::Play { on: false });
        assert_eq!(f.step(200, false, 0, false, 0), NONE, "does not fight the person");
        assert_eq!(f.step(1_900, false, 0, false, 0), NONE, "still waiting well after a short while");
        let mut p = playback(true, 100, 500);
        p.seq = 2;
        f.playback(p);
        assert_eq!(f.step(1_900, false, 0, false, 0), [Step::Play], "the host's newer playback ends the wait before two seconds");

        let mut g = synced(0);
        g.playback(playback(true, 0, 0));
        assert_eq!(g.asked_play(false, 100), Up::Play { on: false });
        assert_eq!(g.step(2_099, false, 0, false, 0), NONE);
        assert_eq!(g.step(2_100, false, 0, false, 0), [Step::Play], "after two seconds it follows the room again");
    }

    #[test]
    fn a_seek_holds_and_refused_puts_the_player_back_where_the_room_is() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.asked_jump(50_000, 100), Up::Jump { at_ms: 50_000 });
        assert_eq!(f.step(200, true, 50_000, false, 0), NONE);
        assert_eq!(f.step(1_900, true, 50_000, false, 0), NONE, "no answer yet");
        f.refused();
        assert_eq!(f.step(1_900, true, 50_000, false, 0), [Step::Jump(1_900)], "refused ends the wait before two seconds");

        let mut g = synced(0);
        g.playback(playback(true, 0, 0));
        assert_eq!(g.asked_play(false, 100), Up::Play { on: false });
        assert_eq!(g.step(200, false, 0, false, 0), NONE);
        g.refused();
        assert_eq!(g.step(200, false, 0, false, 0), [Step::Play], "puts a refused pause back");

        let mut h = synced(0);
        h.playback(playback(true, 0, 0));
        assert_eq!(h.asked_jump(50_000, 100), Up::Jump { at_ms: 50_000 });
        assert_eq!(h.step(200, true, 50_000, false, 0), NONE);
        let mut p = playback(true, 1_000, 200);
        p.seq = 2;
        h.playback(p);
        assert_eq!(h.step(300, true, 50_000, false, 0), [Step::Jump(1_100)], "a newer playback lets it follow again");
    }

    #[test]
    fn a_waiting_player_is_held_back_and_chased_again_once_it_lands() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        assert_eq!(f.wanted_while(3_000, 0, true), None, "waiting holds the room's target back");
        assert_eq!(f.wanted_while(3_000, 0, false), Some((true, 3_000)), "landed, it is chased again");
    }

    #[test]
    fn a_player_that_is_loading_is_left_alone_until_it_has_landed() {
        let mut f = synced(0);
        f.playback(playback(true, 0, 0));
        // Three seconds of buffering at 0 while the room moved on: waiting means no seek, no trim, no play or pause.
        assert_eq!(f.step(3_000, true, 0, true, 0), NONE);
        assert_eq!(f.step(3_000, false, 0, true, 0), NONE);
        // Landed, at the same spot: only now is it chased.
        assert_eq!(f.step(3_100, true, 0, false, 0), [Step::Jump(3_100)]);
        // A seek that is still landing is not chased again, however long it takes.
        assert_eq!(f.step(4_000, true, 0, true, 0), NONE);
        assert_eq!(f.step(4_100, true, 3_100, false, 0), [Step::Speed(1.05)], "landed late: trimmed, not jumped back");
    }

    /// The simulated player: it moves, buffers, lands a seek late and does what step asks.
    struct Player {
        playing: bool,
        place: f64,
        speed: f32,
        stall_until: i64,
        land: Option<(i64, f64)>,
    }

    const LAND_MS: i64 = 400;

    impl Player {
        fn new() -> Self {
            Player { playing: false, place: 0.0, speed: 1.0, stall_until: 0, land: None }
        }

        fn waiting(&self, t: i64) -> bool {
            self.land.is_some() || t < self.stall_until
        }

        fn advance(&mut self, t: i64, dt: i64) {
            if let Some((when, at)) = self.land {
                if t >= when {
                    self.place = at;
                    self.land = None;
                }
                return;
            }
            if self.playing && t >= self.stall_until {
                self.place += dt as f64 * f64::from(self.speed);
            }
        }

        fn read(&self) -> (bool, i64) {
            (self.playing, self.place.round() as i64)
        }

        fn seek(&mut self, at: i64, t: i64) {
            self.land = Some((t + LAND_MS, at as f64));
        }

        fn obey(&mut self, steps: &[Step], t: i64) {
            for step in steps {
                match *step {
                    Step::Play => self.playing = true,
                    Step::Pause => self.playing = false,
                    Step::Jump(at) => self.seek(at, t),
                    Step::Speed(s) => self.speed = s,
                }
            }
        }
    }

    #[derive(Default)]
    struct Tally {
        play: usize,
        pause: usize,
        jump: usize,
        speed: usize,
    }

    struct Node {
        id: String,
        skew: i64,
        follower: Follower,
        player: Player,
        ping_n: u64,
        next_ping: i64,
        sents: Vec<(u64, i64)>,
        up_seed: usize,
        down_seed: usize,
        tally: Tally,
    }

    struct Event {
        at: i64,
        to: usize,
        up: Option<Up>,
        down: Option<Down>,
    }

    /// A room, the host's own player (node 0, which hears the room at once) and members behind late, shuffled mail.
    struct Sim {
        r: Room,
        nodes: Vec<Node>,
        events: Vec<Event>,
        delays: [i64; 6],
        ping_every: i64,
        host_on: bool,
        plays: usize,
        ups_play: usize,
        ups_jump: usize,
    }

    impl Sim {
        fn new(members: &[(&str, i64)], delays: [i64; 6], ping_every: i64) -> Sim {
            let mut r = room();
            let mut hostf = Follower::new();
            hostf.pong(0, 0, 0, 0);
            let mut nodes = vec![Node {
                id: "h".into(),
                skew: 0,
                follower: hostf,
                player: Player::new(),
                ping_n: 0,
                next_ping: i64::MAX,
                sents: Vec::new(),
                up_seed: 0,
                down_seed: 0,
                tally: Tally::default(),
            }];
            for (i, (id, skew)) in members.iter().enumerate() {
                let out = r.take(id, Up::Hello { name: id.to_uppercase(), device: "phone".into() }, 0);
                assert!(matches!(out.as_slice(), [(To::All, Down::View(_))]));
                nodes.push(Node {
                    id: (*id).into(),
                    skew: *skew,
                    follower: Follower::new(),
                    player: Player::new(),
                    ping_n: 0,
                    next_ping: 0,
                    sents: Vec::new(),
                    up_seed: i + 1,
                    down_seed: i + 3,
                    tally: Tally::default(),
                });
            }
            Sim { r, nodes, events: Vec::new(), delays, ping_every, host_on: false, plays: 0, ups_play: 0, ups_jump: 0 }
        }

        fn late(&mut self, i: usize, up: bool) -> i64 {
            let n = &mut self.nodes[i];
            let seed = if up { &mut n.up_seed } else { &mut n.down_seed };
            *seed += 1;
            self.delays[(*seed - 1) % self.delays.len()]
        }

        /// What the host's app does with what the room says: the host's player hears it at once, members late.
        fn send(&mut self, outs: Vec<(To, Down)>, t: i64) {
            for (to, down) in outs {
                if matches!(down, Down::Playback(_)) {
                    self.plays += 1;
                }
                for i in 0..self.nodes.len() {
                    let go = match &to {
                        To::All => true,
                        To::But(id) => &self.nodes[i].id != id,
                        To::One(id) => &self.nodes[i].id == id,
                    };
                    if !go {
                        continue;
                    }
                    if i == 0 {
                        self.hear(0, down.clone(), t);
                    } else {
                        let at = t + self.late(i, false);
                        self.events.push(Event { at, to: i, up: None, down: Some(down.clone()) });
                    }
                }
            }
        }

        fn hear(&mut self, i: usize, down: Down, t: i64) {
            let node = &mut self.nodes[i];
            match down {
                Down::Playback(p) => node.follower.playback(p),
                Down::View(v) => node.follower.playback(v.playback),
                Down::Pong { n, host_ms } => {
                    if let Some(at) = node.sents.iter().position(|(want, _)| *want == n) {
                        let (_, one_sent) = node.sents.remove(at);
                        node.follower.pong(n, one_sent, t + node.skew, host_ms);
                    }
                }
                Down::No { .. } => node.follower.refused(),
                _ => {}
            }
        }

        fn tell(&mut self, i: usize, up: Up, t: i64) {
            match up {
                Up::Play { .. } => self.ups_play += 1,
                Up::Jump { .. } => self.ups_jump += 1,
                _ => {}
            }
            let at = t + self.late(i, true);
            self.events.push(Event { at, to: i, up: Some(up), down: None });
        }

        /// A person presses play or pause on node `i`: their player does it, and the follower says so.
        fn person_press(&mut self, i: usize, on: bool, t: i64) {
            self.nodes[i].player.playing = on;
            let now = t + self.nodes[i].skew;
            let up = self.nodes[i].follower.asked_play(on, now);
            self.tell(i, up, t);
        }

        fn person_seek(&mut self, i: usize, at: i64, t: i64) {
            self.nodes[i].player.seek(at, t);
            let now = t + self.nodes[i].skew;
            let up = self.nodes[i].follower.asked_jump(at, now);
            self.tell(i, up, t);
        }

        fn host_starts(&mut self, t: i64) {
            self.nodes[0].player.playing = true;
            self.host_on = true;
            let out = self.r.host_plays(media("A film"), true, 0, t);
            self.send(out, t);
        }

        fn run(&mut self, end: i64, dt: i64, mut script: impl FnMut(&mut Sim, i64)) {
            let mut t = 0;
            loop {
                if t > 0 {
                    for n in self.nodes.iter_mut() {
                        n.player.advance(t, dt);
                    }
                }
                self.events.sort_by_key(|e| e.at);
                while self.events.first().is_some_and(|e| e.at <= t) {
                    let e = self.events.remove(0);
                    if let Some(up) = e.up {
                        let from = self.nodes[e.to].id.clone();
                        let out = self.r.take(&from, up, t);
                        self.send(out, t);
                    } else if let Some(down) = e.down {
                        self.hear(e.to, down, t);
                    }
                }
                script(self, t);
                for i in 0..self.nodes.len() {
                    let now = t + self.nodes[i].skew;
                    if i > 0 && t >= self.nodes[i].next_ping {
                        let n = &mut self.nodes[i];
                        n.next_ping = t + self.ping_every;
                        n.ping_n += 1;
                        n.sents.push((n.ping_n, now));
                        let up = Up::Ping { n: n.ping_n };
                        self.tell(i, up, t);
                    }
                    let n = &mut self.nodes[i];
                    let (playing, at) = n.player.read();
                    let steps = n.follower.step(now, playing, at, n.player.waiting(t), 0);
                    for s in &steps {
                        match s {
                            Step::Play => n.tally.play += 1,
                            Step::Pause => n.tally.pause += 1,
                            Step::Jump(_) => n.tally.jump += 1,
                            Step::Speed(_) => n.tally.speed += 1,
                        }
                    }
                    n.player.obey(&steps, t);
                    // The host's app reports its player after it has applied what the room said, never before.
                    if i == 0 && self.host_on && !self.nodes[0].player.waiting(t) {
                        let (playing, at) = self.nodes[0].player.read();
                        let out = self.r.host_plays(media("A film"), playing, at, t);
                        self.send(out, t);
                    }
                }
                if t >= end {
                    break;
                }
                t += dt;
            }
        }

        fn host_place(&self) -> i64 {
            self.nodes[0].player.read().1
        }
    }

    const DELAYS: [i64; 6] = [20, 400, 70, 350, 40, 30];
    const DELAYS_SLOW: [i64; 6] = [40, 300, 80, 260, 50, 180];

    #[test]
    fn a_simulated_room_of_four_keeps_everyone_within_three_hundred_ms() {
        let skews = [("a", 3 * 3_600_000i64), ("b", -7 * 3_600_000i64), ("c", 5 * 3_600_000i64 + 123)];
        let mut sim = Sim::new(&skews, DELAYS, 200);
        sim.run(20_000, 50, |s, t| {
            if t == 1_000 {
                s.host_starts(t);
            }
            if t == 4_000 {
                let p = &mut s.nodes[2].player;
                p.place = (p.place - 2_000.0).max(0.0);
            }
            if t == 7_000 {
                s.nodes[3].player.stall_until = 7_500;
            }
        });
        assert!(sim.r.view().playback.playing);
        let host = sim.host_place();
        assert!((host - 19_000).abs() <= 300, "the host's own player stays on the room's line: {host}");
        for n in &sim.nodes {
            let (playing, at) = n.player.read();
            assert!(playing, "{} plays", n.id);
            assert!((at - host).abs() <= 300, "{} is {} ms off at {at}", n.id, (at - host).abs());
        }
        assert_eq!((sim.ups_play, sim.ups_jump), (0, 0), "nobody pressed anything, so nothing was sent");
        assert!(sim.plays <= 5, "{} orders", sim.plays);
        for n in &sim.nodes[1..] {
            let t = &n.tally;
            assert!(t.play <= 1 && t.pause == 0 && t.jump <= 2 && t.speed <= 40, "{}: {} {} {} {}", n.id, t.play, t.pause, t.jump, t.speed);
        }
    }

    #[test]
    fn two_members_pressing_at_once_end_in_one_state_without_an_echo_storm() {
        let mut sim = Sim::new(&[("a", 4 * 3_600_000), ("b", -2 * 3_600_000)], DELAYS, 200);
        sim.run(14_000, 50, |s, t| {
            if t == 1_000 {
                s.host_starts(t);
            }
            if t == 4_000 {
                s.person_seek(1, 10_000, t);
                s.person_seek(2, 20_000, t);
            }
        });
        assert_eq!(sim.ups_jump, 2, "one seek each, and no echo of what they were told");
        assert_eq!(sim.ups_play, 0);
        assert!(sim.plays <= 8, "{} orders", sim.plays);
        let host = sim.host_place();
        let near = |w: i64| (host - (w + 10_000)).abs() <= 1_500;
        assert!(near(10_000) || near(20_000), "the host's own player took one of the two orders: {host}");
        for n in &sim.nodes {
            let at = n.player.read().1;
            assert!((at - host).abs() <= 400, "{} is {} ms off at {at}", n.id, (at - host).abs());
        }
        for n in &sim.nodes[1..] {
            assert!(n.tally.jump <= 3 && n.tally.speed <= 40, "{}: {} {}", n.id, n.tally.jump, n.tally.speed);
        }
    }

    #[test]
    fn a_five_minute_room_with_stalls_and_a_person_stays_steady_with_few_messages() {
        let mut sim = Sim::new(&[("a", 4 * 3_600_000), ("b", -6 * 3_600_000)], DELAYS_SLOW, 2_000);
        sim.run(300_000, 100, |s, t| match t {
            2_000 => s.host_starts(t),
            25_000 => s.nodes[2].player.stall_until = t + 3_000,
            60_000 => s.nodes[1].player.stall_until = t + 4_000,
            80_000 => s.person_press(1, false, t),
            120_000 => s.person_seek(1, 90_000, t),
            160_000 => s.person_press(1, true, t),
            200_000 => s.nodes[1].player.stall_until = t + 2_000,
            _ => {}
        });
        let view = sim.r.view();
        assert!(view.playback.playing);
        let line = project(&view.playback, 300_000);
        let host = sim.host_place();
        assert!((host - line).abs() <= 500, "the host's player is {host}, the room's line {line}");
        assert!((host - 229_800).abs() <= 1_500, "the host's player paused at 80 s, jumped to 90 s and ran again from 160 s: {host}");
        for n in &sim.nodes {
            let (playing, at) = n.player.read();
            assert!(playing, "{} plays", n.id);
            assert!((at - host).abs() <= 500, "{} is {} ms off at {at}", n.id, (at - host).abs());
        }
        assert_eq!((sim.ups_play, sim.ups_jump), (2, 1), "only what the person did was sent");
        assert!(sim.plays <= 10, "{} orders in five minutes", sim.plays);
        for n in &sim.nodes {
            let t = &n.tally;
            assert!(t.play <= 3 && t.pause <= 3 && t.jump <= 6 && t.speed <= 60, "{}: {} {} {} {}", n.id, t.play, t.pause, t.jump, t.speed);
        }
        assert!(sim.nodes[0].tally.pause >= 1 && sim.nodes[0].tally.jump >= 1, "the host's own player obeyed the member");
    }

    #[test]
    fn sending_the_hosts_stream_is_off_at_first_and_ends_with_the_item_or_the_room() {
        let mut r = room();
        assert!(!r.view().sharing.on, "off by default");
        r.host_plays(media("A film"), true, 0, 1_000);
        r.set_sharing(true, 4_000_000, true);
        assert!(r.view().sharing.on);
        r.host_plays(media("Another"), true, 0, 2_000);
        assert!(!r.view().sharing.on, "another item turns sharing off");
        r.set_sharing(true, 4_000_000, true);
        r.set_sharing(false, 0, false);
        assert!(!r.view().sharing.on, "the host can turn it off");
        r.set_sharing(true, 4_000_000, true);
        r.end();
        assert!(!r.view().sharing.on, "the room ending clears it");
    }

    #[test]
    fn a_members_control_messages_are_rate_limited_without_blocking_pings() {
        let mut r = room();
        hello(&mut r, "a", "Ann", 0);
        r.host_plays(media("A film"), true, 0, 0);
        for i in 0..ACT_BURST {
            let has = if i % 2 == 0 { Has::Own } else { Has::OtherVersion };
            assert!(matches!(r.take("a", Up::Has(has), 1_000)[..], [(To::All, Down::View(_))]), "message {i} is allowed");
        }
        assert_eq!(r.take("a", Up::Has(Has::Own), 1_000), [(To::One("a".into()), Down::No { why: No::Bad })], "the burst is full");
        assert_eq!(r.take("a", Up::React { what: "heart".into() }, 1_000), [(To::One("a".into()), Down::No { why: No::Bad })], "reactions share the burst");
        assert!(matches!(r.take("a", Up::Ping { n: 1 }, 1_000)[..], [(To::One(_), Down::Pong { .. })]), "pings still keep the clock");
        assert!(matches!(r.take("a", Up::Has(Has::Own), 1_000 + ACT_WINDOW_MS)[..], [(To::All, Down::View(_))]), "the window frees the burst");
    }

    #[test]
    fn a_medias_identity_holds_its_ids_season_episode_and_channel_and_its_generation_moves_only_with_the_media() {
        let film = media("A film");
        let mut renamed = media("A longer title");
        assert_eq!(film.identity(), renamed.identity(), "a title change is not another item");
        renamed.runtime_ms += 1;
        assert_eq!(film.identity(), renamed.identity(), "length is not identity");
        let mut other_id = media("A film");
        other_id.ids = vec![("tmdb".into(), "2".into())];
        assert_ne!(film.identity(), other_id.identity(), "another id is another item");
        let mut ep1 = media("Show");
        ep1.ids = vec![("tmdb".into(), "9".into())];
        ep1.season = Some(1);
        ep1.episode = Some(1);
        let mut ep2 = ep1.clone();
        ep2.episode = Some(2);
        assert_ne!(ep1.identity(), ep2.identity(), "another episode of the same show is another item");
        let mut ep1_s2 = ep1.clone();
        ep1_s2.season = Some(2);
        assert_ne!(ep1.identity(), ep1_s2.identity(), "another season is another item");
        let mut r = room();
        r.host_plays(film.clone(), true, 0, 100);
        let gen = r.media_generation();
        assert!(r.host_plays(film.clone(), true, 0, 100).is_empty(), "the same timeline sends nothing");
        let _ = r.host_plays(film.clone(), false, 0, 200);
        let _ = r.host_plays(film.clone(), true, 0, 300);
        let _ = r.host_plays(film, true, 5_000, 400);
        assert_eq!(r.media_generation(), gen, "pause, play and seeks keep the playback generation");
        let mut longer = other_id.clone();
        longer.runtime_ms += 1;
        r.host_plays(other_id, true, 0, 500);
        let next = r.media_generation();
        assert_ne!(next, gen, "another item bumps the playback generation");
        r.host_plays(longer, true, 0, 600);
        assert_ne!(r.media_generation(), next, "a new copy of the same id is a new generation");
    }
}
