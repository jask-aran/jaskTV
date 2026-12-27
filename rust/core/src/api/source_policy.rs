//! Source suitability from verified stream metadata, then the provider's advertised tags.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct SourcePolicy {
    pub height: i64,
    prefer_english: bool,
}

impl Default for SourcePolicy {
    fn default() -> Self {
        Self {
            height: 0,
            prefer_english: true,
        }
    }
}

impl SourcePolicy {
    pub fn for_height(height: i64) -> Self {
        Self { height, ..Default::default() }
    }

    pub fn from_query(query: &HashMap<String, String>) -> Self {
        Self {
            height: query
                .get("maxHeight")
                .and_then(|v| v.parse().ok())
                .filter(|h| (0..=4320).contains(h))
                .unwrap_or(0),
            prefer_english: query.get("language").is_none_or(|v| v != "any"),
        }
    }

    pub fn rank(self, name: &str, quality: i64, probe: Option<&Value>) -> (i64, i64, i64) {
        let height = resolution(name, quality, probe);
        let language = if !self.prefer_english {
            0
        } else if let Some(languages) = probe
            .and_then(|p| p["languages"].as_array())
            .filter(|a| !a.is_empty())
        {
            if languages
                .iter()
                .any(|l| matches!(l.as_str(), Some("eng" | "en" | "english" | "und")))
            {
                0
            } else {
                1
            }
        } else if version_label(name, None).1 == 3 {
            1
        } else {
            0
        };
        // Known suitable versions win. If none fit, choose the closest larger one; unknown resolution stays last.
        let (tier, distance) = if height == 0 {
            (2, 0)
        } else if self.height == 0 || height <= self.height {
            (0, -height)
        } else {
            (1, height - self.height)
        };
        (language, tier, distance)
    }

    pub fn rank_row(self, row: &Value) -> (i64, i64, i64, i64, i64) {
        let name = row["sourceName"]
            .as_str()
            .or(row["file"].as_str())
            .or(row["name"].as_str())
            .unwrap_or("");
        let (lang, tier, distance) =
            self.rank(name, row["quality"].as_i64().unwrap_or(0), row.get("probe"));
        let origin = if row["origin"] == "server" || row["id"].is_string() {
            0
        } else if row["origin"] == "torrent" {
            2
        } else {
            1
        };
        // A set source comes before everything. After the rest: one larger than the user wants, one its service still has
        // to fetch, and one that wouldn't play lately.
        let bad = row["did"].as_str().is_some_and(|d| d != "played");
        let lang = if row["set"] == true { -1 } else if bad { lang + 6 } else if row["waiting"] == true { lang + 4 } else if row["over"] == true { lang + 2 } else { lang };
        (
            lang,
            tier,
            distance,
            origin,
            -row["added"].as_i64().unwrap_or(0),
        )
    }
}

/// The measured display class uses width too: a cropped 3840x1600 movie is still a 4K copy.
pub(super) fn resolution(name: &str, quality: i64, probe: Option<&Value>) -> i64 {
    if let Some(p) = probe {
        let w = p["width"].as_i64().unwrap_or(0);
        let h = p["height"].as_i64().unwrap_or(0);
        if w > 0 || h > 0 {
            return match (w, h) {
                (w, h) if w >= 7500 || h >= 4000 => 4320,
                (w, h) if w >= 3700 || h >= 2000 => 2160,
                (w, h) if w >= 2450 || h >= 1350 => 1440,
                (w, h) if w >= 1850 || h >= 1000 => 1080,
                (w, h) if w >= 1200 || h >= 650 => 720,
                (_, h) => {
                    if h > 0 {
                        h
                    } else {
                        480
                    }
                }
            };
        }
    }
    let q = super::quality(name) as i64;
    match if q > 0 { q } else { quality } {
        q if q >= 500 => 4320,
        q if q >= 400 => 2160,
        q if q >= 350 => 1440,
        q if q >= 300 => 1080,
        q if q >= 200 => 720,
        q if q >= 100 => 480,
        _ => 0,
    }
}

pub(super) fn ordered_episodes(mut episodes: Vec<Value>, policy: SourcePolicy) -> Vec<Value> {
    episodes.sort_by_key(|row| policy.rank_row(row));
    merge_episodes(episodes)
}
