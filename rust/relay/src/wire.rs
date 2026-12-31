//! What goes over the wire: the 28-byte header in front of every binary message, and the JSON control messages.
use bytes::Bytes;
use serde::{Deserialize, Serialize};

pub const HEADER_LEN: usize = 28;
pub const VERSION: u8 = 1;
/// The largest binary message from a host (a part), and so the largest the relay will hold or send.
pub const MAX_BINARY: usize = 16 << 20;
/// The largest control message either way.
pub const MAX_CONTROL: usize = 4096;
pub const MAX_RENDITIONS: usize = 3;
/// A part longer than ten minutes is nonsense, not video.
const MAX_PART_MS: u32 = 600_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Init = 1,
    Part = 2,
    State = 3,
    End = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    pub rendition: u8,
    pub flags: u8,
    pub epoch: u32,
    pub seq: u64,
    pub media_ms: u64,
    pub len_ms: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    Short,
    Version,
    Kind,
    Rendition,
    Flags,
    Length,
}

impl Header {
    pub fn parse(b: &[u8]) -> Result<Header, WireError> {
        if b.len() < HEADER_LEN {
            return Err(WireError::Short);
        }
        if b[3] != VERSION {
            return Err(WireError::Version);
        }
        let kind = match b[0] {
            1 => Kind::Init,
            2 => Kind::Part,
            3 => Kind::State,
            4 => Kind::End,
            _ => return Err(WireError::Kind),
        };
        if usize::from(b[1]) >= MAX_RENDITIONS {
            return Err(WireError::Rendition);
        }
        if b[2] & !1 != 0 {
            return Err(WireError::Flags);
        }
        let u32_at = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let u64_at = |i: usize| {
            let mut a = [0u8; 8];
            a.copy_from_slice(&b[i..i + 8]);
            u64::from_be_bytes(a)
        };
        let len_ms = u32_at(24);
        if len_ms > MAX_PART_MS {
            return Err(WireError::Length);
        }
        Ok(Header { kind, rendition: b[1], flags: b[2], epoch: u32_at(4), seq: u64_at(8), media_ms: u64_at(16), len_ms })
    }

    pub fn write(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0] = self.kind as u8;
        b[1] = self.rendition;
        b[2] = self.flags;
        b[3] = VERSION;
        b[4..8].copy_from_slice(&self.epoch.to_be_bytes());
        b[8..16].copy_from_slice(&self.seq.to_be_bytes());
        b[16..24].copy_from_slice(&self.media_ms.to_be_bytes());
        b[24..28].copy_from_slice(&self.len_ms.to_be_bytes());
        b
    }

    /// Begins with a key frame.
    pub fn key(&self) -> bool {
        self.flags & 1 != 0
    }

    /// The header and a payload as one message.
    pub fn build(&self, payload: &[u8]) -> Bytes {
        let mut v = Vec::with_capacity(HEADER_LEN + payload.len());
        v.extend_from_slice(&self.write());
        v.extend_from_slice(payload);
        Bytes::from(v)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenditionInfo {
    pub bps: u64,
    #[serde(default)]
    pub w: u32,
    #[serde(default)]
    pub h: u32,
    #[serde(default)]
    pub codec: String,
}

/// One to three renditions, each with a bit rate.
pub fn renditions_ok(r: &[RenditionInfo]) -> bool {
    !r.is_empty() && r.len() <= MAX_RENDITIONS && r.iter().all(|x| x.bps > 0 && x.codec.len() <= 64)
}

/// A room id is the invitation, so it must be long enough to be unguessable and plain enough to be a path.
pub fn room_id_ok(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum FromHost {
    Open {
        room: String,
        renditions: Vec<RenditionInfo>,
        #[serde(default)]
        max_viewers: Option<u32>,
        #[serde(default)]
        live: bool,
    },
    Renditions {
        renditions: Vec<RenditionInfo>,
    },
    Close,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct HostLimits {
    pub max_rooms: u32,
    pub max_viewers: u32,
    pub max_bps_in: u64,
    pub max_bps_out: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum ToHost {
    Hello { limits: HostLimits },
    Wanted { renditions: Vec<u8> },
    Viewers { n: u32, by: Vec<u32>, out_bps: u64 },
    Refused { why: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wish {
    Auto,
    Fixed(u8),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Q {
    Num(u8),
    Text(String),
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum FromViewerRaw {
    Want { q: Q },
    Have { buffer_ms: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FromViewer {
    Want(Wish),
    Have(u32),
}

impl FromViewer {
    /// None for anything that isn't a valid control message.
    pub fn parse(text: &str) -> Option<FromViewer> {
        if text.len() > MAX_CONTROL {
            return None;
        }
        match serde_json::from_str::<FromViewerRaw>(text).ok()? {
            FromViewerRaw::Have { buffer_ms } => Some(FromViewer::Have(buffer_ms)),
            FromViewerRaw::Want { q: Q::Num(n) } if usize::from(n) < MAX_RENDITIONS => Some(FromViewer::Want(Wish::Fixed(n))),
            FromViewerRaw::Want { q: Q::Text(t) } if t == "auto" => Some(FromViewer::Want(Wish::Auto)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum ToViewer {
    Now { rendition: u8, why: &'static str },
    Room { renditions: Vec<RenditionInfo>, live: bool },
    Gone { why: &'static str },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Header {
        Header { kind: Kind::Part, rendition: 2, flags: 1, epoch: 7, seq: 0x0102_0304_0506, media_ms: 123_456, len_ms: 1000 }
    }

    #[test]
    fn header_round_trip() {
        let h = sample();
        let b = h.write();
        assert_eq!(b.len(), 28);
        assert_eq!(b[3], 1);
        assert_eq!(Header::parse(&b), Ok(h));
        let m = h.build(b"payload");
        assert_eq!(m.len(), 28 + 7);
        assert_eq!(Header::parse(&m), Ok(h));
    }

    #[test]
    fn header_refuses_nonsense() {
        let good = sample().write();
        assert_eq!(Header::parse(&good[..27]), Err(WireError::Short));
        let mut b = good;
        b[3] = 2;
        assert_eq!(Header::parse(&b), Err(WireError::Version));
        let mut b = good;
        b[0] = 0;
        assert_eq!(Header::parse(&b), Err(WireError::Kind));
        b[0] = 5;
        assert_eq!(Header::parse(&b), Err(WireError::Kind));
        let mut b = good;
        b[1] = 3;
        assert_eq!(Header::parse(&b), Err(WireError::Rendition));
        let mut b = good;
        b[2] = 2;
        assert_eq!(Header::parse(&b), Err(WireError::Flags));
        let mut b = good;
        b[24..28].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(Header::parse(&b), Err(WireError::Length));
    }

    #[test]
    fn control_messages() {
        let open: FromHost = serde_json::from_str(r#"{"t":"open","room":"abc","renditions":[{"bps":5,"w":1,"h":2,"codec":"x"}],"live":true}"#).unwrap();
        assert!(matches!(open, FromHost::Open { live: true, max_viewers: None, .. }));
        assert!(matches!(serde_json::from_str::<FromHost>(r#"{"t":"close"}"#), Ok(FromHost::Close)));
        assert!(serde_json::from_str::<FromHost>(r#"{"t":"nope"}"#).is_err());
        assert_eq!(FromViewer::parse(r#"{"t":"want","q":"auto"}"#), Some(FromViewer::Want(Wish::Auto)));
        assert_eq!(FromViewer::parse(r#"{"t":"want","q":2}"#), Some(FromViewer::Want(Wish::Fixed(2))));
        assert_eq!(FromViewer::parse(r#"{"t":"want","q":3}"#), None);
        assert_eq!(FromViewer::parse(r#"{"t":"want","q":"best"}"#), None);
        assert_eq!(FromViewer::parse(r#"{"t":"have","buffer_ms":1500}"#), Some(FromViewer::Have(1500)));
        assert_eq!(FromViewer::parse("not json"), None);
        let s = serde_json::to_string(&ToViewer::Gone { why: "full" }).unwrap();
        assert_eq!(s, r#"{"t":"gone","why":"full"}"#);
        let s = serde_json::to_string(&ToHost::Wanted { renditions: vec![0, 2] }).unwrap();
        assert_eq!(s, r#"{"t":"wanted","renditions":[0,2]}"#);
    }

    #[test]
    fn room_ids() {
        assert!(room_id_ok("0123456789abcdef0123456789abcdef"));
        assert!(!room_id_ok("short"));
        assert!(!room_id_ok("0123456789abcdef/../../etc"));
    }
}
