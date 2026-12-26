//! Android's CastItem. Only portable provider ids cross the link, never a playback URL.
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CastItem {
    pub kind: String,
    pub playlist: String,
    pub id: String,
    pub series: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub position_ms: i64,
    #[serde(default)]
    pub duration_ms: i64,
}

impl CastItem {
    pub fn from_key(key: &str, title: &str, position_ms: i64, duration_ms: i64) -> Option<Self> {
        let mut parts = key.splitn(3, '|');
        let (kind, playlist, rest) = (parts.next()?, parts.next()?, parts.next()?);
        let (kind, series, id) = match kind {
            "movie" | "live" => (kind, None, rest),
            "ep" => {
                let (series, id) = rest.split_once('/')?;
                ("episode", Some(series.into()), id)
            }
            _ => return None,
        };
        let item = Self {
            kind: kind.into(),
            playlist: playlist.into(),
            id: id.into(),
            series,
            title: title.into(),
            position_ms,
            duration_ms,
        };
        item.media_key()?;
        Some(item)
    }

    pub fn media_key(&self) -> Option<String> {
        let valid = |s: &str| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        };
        if !valid(&self.playlist) || !valid(&self.id) {
            return None;
        }
        match self.kind.as_str() {
            "movie" | "live" => Some(format!("{}|{}|{}", self.kind, self.playlist, self.id)),
            "episode" => {
                let series = self.series.as_deref().filter(|s| valid(s))?;
                Some(format!("ep|{}|{series}/{}", self.playlist, self.id))
            }
            _ => None,
        }
    }
}
