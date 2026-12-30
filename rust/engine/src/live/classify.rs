//! What a provider's "live stream" is, from its name and category: its kind, region and genre.

use super::rx;
use crate::matching::fold_superscripts;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Channel,
    /// A numbered stream the provider renames for each event ("US (ESPN+ 12) | Alpha vs. Beta").
    EventSlot,
    /// One show round the clock ("24/7: …").
    Loop,
    Radio,
    /// A row that only divides the list ("##### SPORT #####").
    Divider,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Genre {
    News,
    Sports,
    Entertainment,
    Movies,
    Kids,
    Documentary,
    Music,
    Lifestyle,
    Local,
    Religious,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Class {
    pub kind: Kind,
    /// Country code (`GB`, not `UK`), or the provider's own group when it isn't one (`EXYU`, `4K`).
    pub region: String,
    /// The streaming service the provider files it under ("Prime Video").
    pub service: Option<&'static str>,
    pub genre: Genre,
}

/// What a provider's category says, worked out once for all its streams.
pub struct Category {
    prefix: String,
    looped: bool,
    radio: bool,
    events: bool,
    /// The country, unless the category mixes several.
    region: Option<String>,
    service: Option<&'static str>,
    genre: Genre,
}

impl Category {
    pub fn new(name: &str) -> Self {
        let folded = fold_superscripts(name).to_uppercase();
        let (prefix, theme) = folded.split_once('|').unwrap_or(("", &folded));
        let (prefix, theme) = (prefix.trim(), theme.trim());
        Category {
            looped: prefix == "24/7" || theme.contains("24/7"),
            radio: radio_category().is_match(theme),
            events: eventish_category().is_match(theme),
            region: category_region(prefix, theme),
            service: service(theme),
            genre: genre(theme),
            prefix: prefix.into(),
        }
    }

    pub fn classify(&self, name: &str) -> Class {
        let folded = fold_superscripts(name);
        let name = folded.trim();
        let upper = name.to_uppercase();
        let region = self.region.clone().unwrap_or_else(|| match name_prefix().captures(&upper) {
            Some(c) => country(&c[1]).into(),
            None if self.prefix.is_empty() => "?".into(),
            None => self.prefix.clone(),
        });
        Class {
            kind: self.kind(name),
            region,
            service: self.service.or_else(|| upper.starts_with("RK:").then_some("Roku")),
            genre: if station().is_match(&upper) { Genre::Local } else { self.genre },
        }
    }

    fn kind(&self, name: &str) -> Kind {
        if divider().is_match(name) {
            return Kind::Divider;
        }
        if self.looped || name.starts_with("24/7") {
            return Kind::Loop;
        }
        if self.radio {
            return Kind::Radio;
        }
        // Team and regional channels sit in event categories too ("US: MLB TAMPA BAY RAYS").
        let team = || {
            country_lead().is_match(name)
                && !slot_words().is_match(name)
                && !matchup().is_match(name)
                && !trailing_number().is_match(name)
        };
        if self.events && !team() { Kind::EventSlot } else { Kind::Channel }
    }
}

rx!(divider, r"#{3,}|^\s*[=*★-]{3,}");
rx!(eventish_category, r"\b(PPV|EVENTS?|REPLAY)\b");
rx!(radio_category, r"\bRADIOS?\b");
rx!(country_lead, r"^[A-Z]{2,3}\s*:\s*");
rx!(slot_words, r"(?i)\b(PPV|EVENT)\b|\|");
rx!(trailing_number, r"\b\d{1,4}\s*$");
rx!(matchup, r"(?i)\b(vs?\.?|at)\s+\S|\s@\s");

/// The provider's code as a country code.
pub fn country(code: &str) -> &str {
    match code {
        "UK" => "GB",
        "USA" => "US",
        c => c,
    }
}

rx!(name_prefix, r"^([A-Z]{2})(?:-[A-Z]+)?\s*:");
rx!(india, r"HINDI|TAMIL|TELUGU|TELEGU|PUNJABI|MALAYALAM|MARATHI|KANNADA|BENGALI|BANGAL|GUJARATI|BHOJPURI|ODISHA|INDIA|BOLLYWOOD");

fn category_region(prefix: &str, theme: &str) -> Option<String> {
    if prefix == "ASIA" {
        for (word, code) in [("PAKISTAN", "PK"), ("BANGLADESH", "BD"), ("NEPAL", "NP"), ("SINHALA", "LK"), ("UK", "GB")] {
            if theme.contains(word) {
                return Some(code.into());
            }
        }
        if india().is_match(theme) {
            return Some("IN".into());
        }
    }
    // Prefixes that aren't a country: the channel's own name decides.
    let mixed = ["4K", "8K", "VIP", "TS", "WT", "ASIA", "FOR ADULTS", "24/7", ""];
    (!mixed.contains(&prefix)).then(|| country(prefix).into())
}

fn service(theme: &str) -> Option<&'static str> {
    const SERVICES: &[(&str, &str)] = &[
        ("PRIME", "Prime Video"), ("AT&T", "AT&T"), ("TUBI", "Tubi"), ("ROKU", "Roku"), ("PEACOCK", "Peacock"),
        ("NETFLIX", "Netflix"), ("HULU", "Hulu"), ("DISNEY+", "Disney+"), ("HBO MAX", "HBO Max"),
        ("PARAMOUNT+", "Paramount+"), ("PLUTO", "Pluto TV"), ("SAMSUNG", "Samsung TV Plus"), ("YUPP", "YuppTV"),
        ("BBC IPLAYER", "BBC iPlayer"), ("ITV X", "ITVX"), ("9NOW", "9Now"), ("ONEPLAY", "OnePlay"),
    ];
    SERVICES
        .iter()
        .find(|(key, _)| theme.contains(key))
        .map(|(_, label)| *label)
}

rx!(station, r"\(([KW][A-Z]{2,3})(?:[-/ ][A-Z0-9-]+)?\)|\b[KW][A-Z]{2,3}-(?:DT|TV|LD|CD)\b");
rx!(network_theme, r"^(NBC|FOX|CBS|ABC|CW|MIAMI|TELEMUNDO NETWORK|SPECTRUM NETWORK)\b");
rx!(sports_theme, r"SPORT|SOCCER|FOOTBALL|CRICKET|NBA|NFL|NHL|MLB|RACING|GOLF|TENNIS|RUGBY|AFL|NRL|UFC");

fn genre(theme: &str) -> Genre {
    let has = |words: &[&str]| words.iter().any(|w| theme.contains(w));
    if network_theme().is_match(theme) {
        Genre::Local
    } else if has(&["NEWS"]) {
        Genre::News
    } else if sports_theme().is_match(theme) {
        Genre::Sports
    } else if has(&["KIDS", "CARTOON", "CHILD", "FAMILY"]) {
        Genre::Kids
    } else if has(&["CINEMA", "MOVIE", "FILM"]) {
        Genre::Movies
    } else if has(&["DOCU", "DOCS"]) {
        Genre::Documentary
    } else if has(&["MUSIC"]) {
        Genre::Music
    } else if has(&["RELIGI"]) {
        Genre::Religious
    } else if has(&["ENTERTAINMENT", "GENERAL"]) {
        Genre::Entertainment
    } else {
        Genre::Other
    }
}

rx!(name_news, r"(?i)\bNEWS\b");
rx!(name_sports, r"(?i)\bSPORTS?\b|\bESPN|\bCRICKET\b|\bGOLF\b|\bRACING\b");
rx!(name_kids, r"(?i)\bKIDS\b|CARTOON|\bJUNIOR\b|NICK\s?JR|DISNEY JR");
rx!(name_movies, r"(?i)\bMOVIES?\b|\bCINEMA\b|\bFILMS?\b");

/// Obvious words in the channel's own name, for when neither its category nor its identity says.
pub fn genre_from_name(name: &str) -> Genre {
    if name_news().is_match(name) {
        Genre::News
    } else if name_sports().is_match(name) {
        Genre::Sports
    } else if name_kids().is_match(name) {
        Genre::Kids
    } else if name_movies().is_match(name) {
        Genre::Movies
    } else {
        Genre::Other
    }
}

/// IPTV-org's category ids as a genre: the first one we know.
pub fn genre_of<S: AsRef<str>>(categories: &[S]) -> Option<Genre> {
    categories.iter().find_map(|c| {
        Some(match c.as_ref() {
            "news" | "business" | "weather" | "legislative" => Genre::News,
            "sports" | "outdoor" | "auto" => Genre::Sports,
            "kids" | "animation" => Genre::Kids,
            "movies" | "classic" => Genre::Movies,
            "documentary" | "science" | "education" | "culture" => Genre::Documentary,
            "music" => Genre::Music,
            "lifestyle" | "cooking" | "travel" | "relax" | "shop" => Genre::Lifestyle,
            "religious" => Genre::Religious,
            "entertainment" | "comedy" | "series" | "family" | "general" => Genre::Entertainment,
            _ => return None,
        })
    })
}

/// A region's name; an unknown code is its own name. `AR` is the providers' Arabic group, not Argentina.
pub fn region_label(code: &str) -> &str {
    const LABELS: &[(&str, &str)] = &[
        ("AU", "Australia"), ("US", "United States"), ("GB", "United Kingdom"), ("IN", "India"), ("CA", "Canada"),
        ("NZ", "New Zealand"), ("IE", "Ireland"), ("PK", "Pakistan"), ("BD", "Bangladesh"), ("NP", "Nepal"),
        ("LK", "Sri Lanka"), ("AR", "Arabic"), ("ES", "Spain"), ("FR", "France"), ("DE", "Germany"), ("IT", "Italy"),
        ("NL", "Netherlands"), ("SE", "Sweden"), ("DK", "Denmark"), ("NO", "Norway"), ("FI", "Finland"),
        ("PT", "Portugal"), ("PL", "Poland"), ("TR", "Turkey"), ("MX", "Mexico"), ("BR", "Brazil"), ("AL", "Albania"),
        ("AT", "Austria"), ("CH", "Switzerland"), ("BE", "Belgium"), ("GR", "Greece"), ("IL", "Israel"),
        ("IR", "Iran"), ("RU", "Russia"), ("CZ", "Czechia"), ("HU", "Hungary"), ("RO", "Romania"), ("BG", "Bulgaria"),
        ("HR", "Croatia"), ("PH", "Philippines"), ("TH", "Thailand"), ("ID", "Indonesia"), ("KR", "Korea"),
        ("JP", "Japan"), ("AFR", "Africa"), ("ASIA", "Asia (other)"), ("EXYU", "Former Yugoslavia"),
        ("LA", "Latin America"), ("?", "Other countries"),
    ];
    LABELS.iter().find(|(c, _)| *c == code).map_or(code, |(_, label)| label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(name: &str, category: &str) -> Class {
        Category::new(category).classify(name)
    }

    #[test]
    fn kinds() {
        let k = |name, category| classify(name, category).kind;
        assert_eq!(k("##### SPORT ᴴᴰ #####", "US| SPORT ᴴᴰ"), Kind::Divider);
        assert_eq!(k("24/7: EXAMPLE SHOW", "US| 24/7 COMEDY ᴿᴬᵂ"), Kind::Loop);
        assert_eq!(k("US (SVC+ 12) | League: Alpha vs. Beta (2026-01-02 19:00:10)", "US| SVC+ PPV"), Kind::EventSlot);
        assert_eq!(k("- NO EVENT STREAMING - | US: SVC PPV 210", "US| SVC PPV ⱽᴵᴾ"), Kind::EventSlot);
        assert_eq!(k("US: EXAMPLE TEAM NETWORK ᴿᴬᵂ", "US| TEAM PPV"), Kind::Channel);
        assert_eq!(k("NL: EXAMPLE 538", "NL| RADIO LIVE"), Kind::Radio);
    }

    #[test]
    fn regions_services_and_genres() {
        assert_eq!(classify("UK: EXAMPLE ONE HD", "UK| GENERAL ᴴᴰ").region, "GB");
        assert_eq!(classify("HINDI: EXAMPLE NEWS", "ASIA| HINDI").region, "IN");
        assert_eq!(classify("PK: EXAMPLE TV", "ASIA| PAKISTAN").region, "PK");
        assert_eq!(classify("FR: EXAMPLE 8K", "8K| CINEMA").region, "FR");
        assert_eq!(classify("EXAMPLE", "").region, "?");
        assert_eq!(classify("PRIME: EXAMPLE ᴿᴬᵂ", "US| PRIME ᴿᴬᵂ ⁶⁰ᶠᵖˢ").service, Some("Prime Video"));
        assert_eq!(classify("US: NBC 4 (WXYZ) EXAMPLE CITY HD", "US| NEWS ᴴᴰ").genre, Genre::Local);
        assert_eq!(classify("UK: EXAMPLE NEWS HD", "UK| NEWS ᴴᴰ/ᴿᴬᵂ").genre, Genre::News);
    }
}
