//! Recording's pure plan: what is to be recorded, when, and where it may go. A rule says what someone wants: one
//! programme, every new episode of a series, or every game of a team. The guide's airings, what was already recorded and
//! the clock (as unix ms, passed in) are all the planner reads: it opens no stream, touches no file and starts no thread.
//!
//! The same airing gives the same job id on every device and after a restart, because ids are made from what is recorded
//! (a numbered episode's title and episode, a game's teams and first start, a daily programme's first start, or a one-off rule), never from a clock or a random number. Across several
//! devices a job goes first to the device it was meant for, then the main one, then servers and desktops, then phones and
//! TVs that have room and, for a TV, a chosen folder.
//!
//! The planner first groups airings into Things (an episode, a cluster of unnumbered showings, a game, a one-off), then
//! chooses one airing for each Thing that is wanted. The functions themselves live in plan.rs: `jobs` builds the padded jobs and trims padding where back-to-back jobs on
//! one stream would overlap, `clash` says when to ask, `decide` resolves that question, and `turn` orders the devices.

use serde::{Deserialize, Serialize};

pub mod capture;
pub mod plan;
pub mod run;
pub use plan::{clash, decide, jobs, turn};

/// The kind of rule: one programme, a series' new episodes, or every game a team plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    #[default]
    Once,
    Series,
    Team,
}

/// Who asked for a recording, and from which device and profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Who {
    pub device: String,
    pub name: String,
    pub profile: String,
}

/// A standing request to record something.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub kind: Kind,
    /// The guide title for a series, the team id for a team, or "source|stream|start" for once.
    pub key: String,
    pub title: String,
    pub source: String,
    pub stream: String,
    pub channel: String,
    pub at: i64,
    pub end: i64,
    pub by: Who,
    /// A device this is meant for; None: wherever it fits best.
    pub to: Option<String>,
    /// Turned off: it plans nothing.
    pub off: bool,
}

/// One programme in the guide that a rule may record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Airing {
    pub title: String,
    /// The episode as the guide has it, when it has one.
    pub episode: Option<String>,
    pub new: Option<bool>,
    pub repeat: Option<bool>,
    pub source: String,
    pub stream: String,
    pub channel: String,
    pub at: i64,
    pub end: i64,
    pub sport: bool,
    pub teams: Vec<String>,
    pub archive: bool,
}

/// What is to be recorded: the programme's own times, and the padded times around them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub rule: String,
    pub title: String,
    pub episode: Option<String>,
    pub source: String,
    pub stream: String,
    pub channel: String,
    pub at: i64,
    pub end: i64,
    pub from: i64,
    pub until: i64,
    pub sport: bool,
    pub archive: bool,
    pub to: Option<String>,
    pub skip: bool,
}

/// How a past job ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    #[default]
    Whole,
    Part,
    Missed,
    /// Recorded from a repeat showing that stood in for the missed one.
    Replay,
}

/// What became of a job.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Done {
    pub job: String,
    pub title: String,
    pub episode: Option<String>,
    pub at: i64,
    pub end: i64,
    pub device: String,
    pub file: String,
    pub bytes: u64,
    pub state: State,
    pub why: Option<String>,
    pub by: Who,
}

/// A device that may take a job.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Device {
    #[default]
    Desktop,
    Phone,
    Tv,
    Server,
}

impl Device {
    /// The recording role for a client's kind: an Android tablet has the phone layout and rules.
    pub fn of_kind(kind: &str) -> Device {
        match kind {
            "phone" | "android" | "tablet" => Device::Phone,
            "tv" => Device::Tv,
            "core" | "server" => Device::Server,
            _ => Device::Desktop,
        }
    }

    /// Its name in the recording routes' device rows.
    pub fn kind_name(self) -> &'static str {
        match self {
            Device::Desktop => "desktop",
            Device::Phone => "phone",
            Device::Tv => "tv",
            Device::Server => "server",
        }
    }
}

/// A device as the planner sees it: able to take work now, whether it is the main one, its room, and whether a TV has a
/// folder, USB drive or network folder chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Recorder {
    pub id: String,
    pub kind: Device,
    pub able: bool,
    pub main: bool,
    pub free: u64,
    pub folder: bool,
}

/// When a job should be put to someone, before it is recorded without an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clash {
    /// Five minutes before the padded start.
    Soon,
    /// One minute before the padded start.
    Now,
}

/// What to do with a job now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// There is still time and no answer yet.
    Wait,
    /// Record it: answered yes, or nobody answered by the padded start.
    Record,
    /// Leave it: answered "keep watching", or the job is skipped.
    Leave,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_json_is_camel_case_defaulted_and_ignores_unknown_fields() {
        let r: Rule = serde_json::from_str(r#"{"id":"r1","kind":"series","key":"Show","by":{"device":"d","name":"N","profile":"p"},"extra":"x"}"#).unwrap();
        assert_eq!(r.kind, Kind::Series);
        assert_eq!(r.by.name, "N");
        assert!(r.at == 0 && !r.off && r.to.is_none());
        let j: Job = serde_json::from_str(r#"{"id":"j","rule":"r1","from":10,"until":20,"skip":true,"unknown":1}"#).unwrap();
        assert!(j.skip && j.at == 0 && j.episode.is_none());
        let d: Done = serde_json::from_str(r#"{"job":"j","state":"replay","bytes":7}"#).unwrap();
        assert_eq!(d.state, State::Replay);
        let rec: Recorder = serde_json::from_str(r#"{"id":"tv","kind":"tv","folder":true}"#).unwrap();
        assert_eq!(rec.kind, Device::Tv);
        let a: Airing = serde_json::from_str(r#"{"title":"T","new":true,"repeat":false,"at":1}"#).unwrap();
        assert_eq!((a.new, a.repeat), (Some(true), Some(false)));
        let v = serde_json::to_value(Kind::Once).unwrap();
        assert_eq!(v, "once");
    }

    #[test]
    fn a_tablet_is_a_phone_in_recording_kinds_and_storage() {
        assert_eq!(Device::of_kind("tablet"), Device::Phone);
        assert_eq!(Device::of_kind("tablet").kind_name(), "phone");
        assert_eq!((Device::of_kind("phone"), Device::of_kind("tv"), Device::of_kind("core"), Device::of_kind("other")),
            (Device::Phone, Device::Tv, Device::Server, Device::Desktop));
        let tablet = Recorder { id: "tab".into(), kind: Device::of_kind("tablet"), able: true, main: false, free: 8_000_000_000 - 1, folder: true };
        assert!(plan::turn(&[tablet], &Job::default()).is_empty(), "a tablet with less than 8 GB is not offered a job");
    }
}
