//! The real channel a provider's name or guide id means, from IPTV-org's public catalogue (names, countries,
//! categories and logos; no streams). An ambiguous name gives nothing rather than a guess.

use super::{classify, names};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    /// IPTV-org's id ("CNN.us"), which providers also use as guide ids.
    pub id: String,
    pub name: String,
    pub country: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub logo: Option<String>,
}

#[derive(Default)]
pub struct Identities {
    all: Vec<Identity>,
    by_key: HashMap<String, Vec<u32>>,
    by_id: HashMap<String, u32>,
}

#[derive(Deserialize)]
struct RawChannel {
    id: String,
    name: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    alt_names: Vec<String>,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    closed: Option<String>,
}

#[derive(Deserialize)]
struct RawLogo {
    channel: String,
    url: String,
    #[serde(default)]
    feed: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    in_use: Option<bool>,
    #[serde(default)]
    width: Option<f64>,
}

/// IPTV-org's `channels.json` and `logos.json`, cut down to what matching needs (8 + 6 MB to about 4).
pub fn trim(channels: impl std::io::Read, logos: impl std::io::Read) -> Result<Vec<Identity>, String> {
    let channels: Vec<RawChannel> = serde_json::from_reader(channels).map_err(|e| e.to_string())?;
    let logos: Vec<RawLogo> = serde_json::from_reader(logos).unwrap_or_default();
    let mut best: HashMap<String, (i64, String)> = HashMap::new();
    for l in logos {
        let svg = l.format.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("svg")) || l.url.ends_with(".svg");
        if svg || l.in_use == Some(false) || !l.url.starts_with("http") {
            continue;
        }
        // Widest first; a feed's own logo ("+1", regional) ranks below the channel's.
        let feed = l.feed.as_deref().is_some_and(|f| !f.is_empty());
        let score = l.width.unwrap_or(0.0) as i64 - if feed { 10_000 } else { 0 };
        if best.get(&l.channel).is_none_or(|(s, _)| *s < score) {
            best.insert(l.channel, (score, l.url));
        }
    }
    Ok(channels
        .into_iter()
        .filter(|c| c.closed.as_deref().unwrap_or("").is_empty() && !c.id.is_empty() && !c.name.is_empty())
        .map(|c| Identity {
            country: classify::country(&c.country).to_string(),
            logo: best.remove(&c.id).map(|(_, url)| url),
            aliases: c.alt_names,
            categories: c.categories,
            id: c.id,
            name: c.name,
        })
        .collect())
}

impl Identities {
    pub fn new(all: Vec<Identity>) -> Self {
        let mut by_key: HashMap<String, Vec<u32>> = HashMap::new();
        let mut by_id = HashMap::with_capacity(all.len());
        for (i, c) in all.iter().enumerate() {
            let i = i as u32;
            by_id.insert(c.id.to_lowercase(), i);
            for name in std::iter::once(&c.name).chain(&c.aliases) {
                let k = names::alias_key(name);
                if k.len() < 3 {
                    continue; // too short to tell channels apart
                }
                let list = by_key.entry(k).or_default();
                if !list.contains(&i) {
                    list.push(i);
                }
            }
        }
        Identities { all, by_key, by_id }
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// The one channel of `country` a cleaned name means, or none.
    pub fn named(&self, name: &str, country: &str) -> Option<&Identity> {
        let key = names::alias_key(name);
        let mut here: Vec<&Identity> =
            self.by_key.get(&key)?.iter().map(|&i| &self.all[i as usize]).filter(|c| c.country == country).collect();
        // Of several that answer to it, the one it is the name of: "BBC 1" is also an old name of others.
        if here.len() > 1 {
            here.retain(|c| names::alias_key(&c.name) == key);
        }
        if here.len() == 1 { Some(here[0]) } else { None }
    }

    /// The channel a provider's guide id names ("cnn.us"), in any case.
    pub fn guide(&self, id: &str) -> Option<&Identity> {
        Some(&self.all[*self.by_id.get(&id.trim().to_lowercase())? as usize])
    }
}
