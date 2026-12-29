//! Source suitability from verified stream metadata, then the provider's advertised tags.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct SourcePolicy {
    pub height: i64,
    prefer_english: bool,
    /// The codes of the language the title was made in, when that isn't English.
    original: &'static [&'static str],
}

const ENGLISH: &[&str] = &["eng", "en", "english"];
/// A language as TMDB writes it, then as files do.
const LANGUAGES: &[&[&str]] = &[
    &["pt", "por"], &["fr", "fre", "fra"], &["de", "ger", "deu"], &["es", "spa"], &["it", "ita"], &["ja", "jpn"], &["ko", "kor"],
    &["zh", "chi", "zho", "cmn", "yue"], &["cn", "yue", "chi", "zho"], &["ru", "rus"], &["hi", "hin"], &["ta", "tam"], &["te", "tel"],
    &["ml", "mal"], &["pa", "pan"], &["bn", "ben"], &["ur", "urd"], &["ar", "ara"], &["fa", "per", "fas"], &["tr", "tur"], &["nl", "dut", "nld"],
    &["sv", "swe"], &["da", "dan"], &["no", "nor", "nob"], &["nb", "nob", "nor"], &["fi", "fin"], &["is", "ice", "isl"], &["pl", "pol"], &["cs", "cze", "ces"],
    &["hu", "hun"], &["ro", "rum", "ron"], &["el", "gre", "ell"], &["he", "heb"], &["th", "tha"], &["id", "ind"], &["vi", "vie"], &["uk", "ukr"], &["sr", "srp"],
];

impl Default for SourcePolicy {
    fn default() -> Self {
        Self {
            height: 0,
            prefer_english: true,
            original: &[],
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
            original: &[],
        }
    }

    /// For the copies of one title, whose own language then counts for more than a dub's.
    pub fn of(self, ix: &Index, show: bool, id: i64) -> Self {
        self.made_in(ix.info(show, id).and_then(|i| i.original_language).as_deref().unwrap_or(""))
    }

    fn made_in(self, language: &str) -> Self {
        Self { original: LANGUAGES.iter().find(|l| l[0] == language).copied().unwrap_or(&[]), ..self }
    }

    /// 0: in English, or may well be. 1: in its own language, and nothing says it is meant for English speakers.
    /// 2: in another. A provider's "EN" on a foreign film means its subtitles, so it counts with the film's own sound;
    /// sound that doesn't say what it is ("und") says nothing, and the provider's word is taken.
    fn language(self, name: &str, probe: Option<&Value>) -> i64 {
        let heard: Vec<&str> = probe.and_then(|p| p["languages"].as_array()).into_iter().flatten().filter_map(Value::as_str)
            .filter(|l| !matches!(*l, "" | "und" | "mis" | "mul" | "zxx")).collect();
        let has = |codes: &[&str]| heard.iter().any(|l| codes.contains(l));
        if !self.prefer_english || has(ENGLISH) {
            return 0;
        }
        let own = has(self.original);
        match version_label(name, None).1 {
            0 | 1 if heard.is_empty() || own || self.original.is_empty() => 0,
            2 if heard.is_empty() => 0,
            2 if own => 1,
            _ => 2,
        }
    }

    pub fn rank(self, name: &str, quality: i64, probe: Option<&Value>) -> (i64, i64, i64) {
        let height = resolution(name, quality, probe);
        let language = self.language(name, probe);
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
        let lang = if row["set"] == true { -1 } else if bad { lang + 9 } else if row["waiting"] == true { lang + 6 } else if row["over"] == true { lang + 3 } else { lang };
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

#[cfg(test)]
mod tests {
    use super::*;

    /// City of God, as the playlist had it on 2026-12-29: a small German file whose sound says nothing was the default.
    #[test]
    fn a_foreign_film_defaults_to_its_own_sound() {
        let file = |w: i64, h: i64, languages: &[&str]| json!({ "width": w, "height": h, "languages": languages });
        let copies = [
            ("DE - City of God", file(608, 320, &["und"])),
            ("FR - La Cité de Dieu (2002)", file(1920, 1080, &["fre", "por", "fre"])),
            ("GR - City of God (2002)", file(1920, 1080, &[])),
            ("EN-TOP - 25. City of God (2002)", file(1920, 1040, &["por"])),
            ("NL - City of God", file(1920, 1080, &["por"])),
            ("NF - City of God", file(720, 392, &["por"])),
        ];
        let first = |policy: SourcePolicy, copies: &[(&'static str, Value)]| copies.iter().min_by_key(|(n, p)| policy.rank(n, 0, Some(p))).unwrap().0;
        let policy = SourcePolicy::default().made_in("pt");
        assert_eq!(first(policy, &copies), "EN-TOP - 25. City of God (2002)");
        let rest: Vec<_> = copies.iter().filter(|c| !c.0.starts_with("EN")).cloned().collect();
        assert_eq!(first(policy, &rest), "NF - City of God", "its own sound before one meant for others");
        // An English film: what is dubbed stays behind, and so does what is called English and isn't.
        let english = [("EN - X", file(1920, 1080, &["ger"])), ("X", file(1280, 720, &["eng"])), ("DE - X", file(3840, 2160, &["ger", "eng"]))];
        assert_eq!(first(SourcePolicy::default(), &english[1..]), "DE - X", "English sound is English, whoever it is for");
        assert_eq!(first(policy, &english[..2]), "X");
    }
}
