//! The shapes of motor racing's circuits, from an open collection of them (github.com/bacinger/f1-circuits, MIT), matched
//! to a race by where it is, or by the words of its circuit's name and town.

use super::names::words;
use super::schedule::{list, text, Feed};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Changes a few times a year.
pub fn feed() -> Feed {
    Feed { name: "circuits".into(), url: "https://raw.githubusercontent.com/bacinger/f1-circuits/master/f1-circuits.geojson".into(), fresh_minutes: 30 * 24 * 60 }
}

/// Where a race is, as its source says it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Whereabouts {
    pub circuit: Option<String>,
    pub town: Option<String>,
    pub country: Option<String>,
    /// Longitude and latitude.
    pub point: Option<(f64, f64)>,
}

impl Whereabouts {
    /// ESPN's `circuit` or Jolpica's `Circuit`.
    pub fn read(v: &Value) -> Self {
        let own = |v: &Value| text(v).map(str::to_string);
        let number = |v: &Value| text(v)?.parse::<f64>().ok();
        let at = &v["Location"];
        Whereabouts {
            circuit: own(&v["fullName"]).or_else(|| own(&v["circuitName"])),
            town: own(&v["address"]["city"]).or_else(|| own(&at["locality"])),
            country: own(&v["address"]["country"]).or_else(|| own(&at["country"])),
            point: number(&at["long"]).zip(number(&at["lat"])),
        }
    }

    fn text(&self) -> String {
        [&self.circuit, &self.town, &self.country].into_iter().flatten().map(String::as_str).collect::<Vec<_>>().join(" ")
    }

    /// The end of a race's name that is its place: "STC Saudi Arabian" is Saudi Arabian, by the country's name. A last word
    /// that isn't in its address ("Dutch") stands alone.
    pub fn place(&self, title: &str) -> String {
        let here = words(&self.text());
        let same = |word: &str| {
            let word = words(word);
            let word = word.trim();
            // "Arabian" is Arabia's.
            !word.is_empty() && here.split_whitespace().any(|h| h == word || h.len() >= 4 && word.starts_with(h))
        };
        let all: Vec<&str> = title.split_whitespace().collect();
        let Some(last) = all.len().checked_sub(1) else { return title.to_string() };
        let mut from = last;
        while same(all[last]) && from > 0 && same(all[from - 1]) && all[from - 1] != all[last] {
            from -= 1;
        }
        all[from..].join(" ")
    }
}

struct Circuit { words: HashSet<String>, points: Vec<(f64, f64)> }

pub struct Circuits(Vec<Circuit>);

impl Circuits {
    pub fn read(geojson: &[u8]) -> Self {
        let v: Value = serde_json::from_slice(geojson).unwrap_or_default();
        let of = |f: &Value| {
            let name = [&f["properties"]["Name"], &f["properties"]["Location"]].into_iter().filter_map(text).collect::<Vec<_>>().join(" ");
            let points: Vec<(f64, f64)> = list(&f["geometry"]["coordinates"]).iter().filter_map(|p| Some((p[0].as_f64()?, p[1].as_f64()?))).collect();
            (points.len() > 2).then(|| Circuit { words: words(&name).split_whitespace().map(str::to_string).collect(), points })
        };
        Circuits(list(&v["features"]).iter().filter_map(of).collect())
    }

    /// A circuit's shape, as an SVG path on a 200 by 200 grid.
    pub fn outline(&self, at: &Whereabouts) -> Option<String> {
        let near = |c: &Circuit| at.point.is_some_and(|(x, y)| c.points.iter().any(|p| (p.0 - x).hypot(p.1 - y) < 0.03));
        self.0.iter().find(|c| near(c)).or_else(|| self.named(at)).map(|c| path(&c.points))
    }

    /// The one with most of a name's words, each worth less the more circuits have it: "circuit" says nothing.
    fn named(&self, at: &Whereabouts) -> Option<&Circuit> {
        let mut have: HashMap<&str, f64> = HashMap::new();
        for w in self.0.iter().flat_map(|c| &c.words) {
            *have.entry(w).or_default() += 1.0;
        }
        let name = words(&[&at.circuit, &at.town].into_iter().flatten().map(String::as_str).collect::<Vec<_>>().join(" "));
        let name: HashSet<&str> = name.split_whitespace().filter(|w| w.len() > 2).collect();
        let score = |c: &Circuit| c.words.iter().filter(|w| name.contains(w.as_str())).map(|w| 1.0 / have[w.as_str()]).sum::<f64>();
        self.0.iter().map(|c| (score(c), c)).filter(|(s, _)| *s >= 1.0).max_by(|a, b| a.0.total_cmp(&b.0)).map(|x| x.1)
    }
}

fn path(points: &[(f64, f64)]) -> String {
    // A degree across is shorter than one up, by how far from the equator it is.
    let across = points[0].1.to_radians().cos();
    let flat: Vec<(f64, f64)> = points.iter().map(|p| (p.0 * across, -p.1)).collect();
    let least = |f: fn(&(f64, f64)) -> f64| flat.iter().map(f).fold(f64::MAX, f64::min);
    let most = |f: fn(&(f64, f64)) -> f64| flat.iter().map(f).fold(f64::MIN, f64::max);
    let (x0, y0, w, h) = (least(|p| p.0), least(|p| p.1), most(|p| p.0) - least(|p| p.0), most(|p| p.1) - least(|p| p.1));
    let scale = 180.0 / w.max(h).max(1e-9);
    let mut out = String::new();
    let mut last: Option<(f64, f64)> = None;
    for p in &flat {
        let (x, y) = ((p.0 - x0) * scale + (200.0 - w * scale) / 2.0, (p.1 - y0) * scale + (200.0 - h * scale) / 2.0);
        // Nearer than this, a point can't be seen.
        if last.is_some_and(|l| (l.0 - x).hypot(l.1 - y) < 0.8) { continue; }
        out.push_str(&format!("{}{x:.1} {y:.1}", if last.is_some() { 'L' } else { 'M' }));
        last = Some((x, y));
    }
    out + "Z"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn espn(circuit: &str, city: &str, country: &str) -> Whereabouts {
        Whereabouts::read(&json!({"fullName": circuit, "address": {"city": city, "country": country}}))
    }

    /// By its point, or by the words only it has; one the collection hasn't got has no shape.
    #[test]
    fn a_race_finds_its_circuit() {
        let one = |name: &str, town: &str, x: f64, y: f64| json!({"properties": {"Name": name, "Location": town}, "geometry": {"coordinates": [[x, y], [x + 0.01, y], [x, y + 0.02], [x, y]]}});
        let all = Circuits::read(&serde_json::to_vec(&json!({"features": [one("Marina Bay Street Circuit", "Singapore", 103.8, 1.3), one("Yas Marina Circuit", "Abu Dhabi", 54.6, 24.5), one("Jeddah Corniche Circuit", "Jeddah", 39.1, 21.6), one("Las Vegas Street Circuit", "Las Vegas", -115.2, 36.1)]})).unwrap());
        let which = |at: &Whereabouts| all.outline(at).map(|p| all.0.iter().position(|c| path(&c.points) == p).unwrap());
        assert_eq!([espn("Marina Bay Street Circuit", "Singapore", "Singapore"), espn("Yas Marina Circuit", "Abu Dhabi", "United Arab Emirates"), espn("Jeddah Street Circuit", "Jeddah", "Saudi Arabia"), espn("Madring", "Madrid", "Spain")].map(|a| which(&a)), [Some(0), Some(1), Some(2), None]);
        let jolpica = Whereabouts::read(&json!({"circuitName": "Another name", "Location": {"lat": "21.61", "long": "39.1", "locality": "Elsewhere", "country": "KSA"}}));
        assert_eq!(which(&jolpica), Some(2));
        let shape = all.outline(&jolpica).unwrap();
        assert!(shape.starts_with('M') && shape.ends_with('Z') && shape.contains("10.0"), "{shape}");
    }

    /// The sponsor before a race's place goes, by its address and no list of either.
    #[test]
    fn a_race_goes_by_its_place() {
        for (title, circuit, city, country, want) in [
            ("STC Saudi Arabian", "Jeddah Street Circuit", "Jeddah", "Saudi Arabia", "Saudi Arabian"), ("Heineken São Paulo", "Autodromo Jose Carlos Pace", "Sao Paulo", "Brazil", "São Paulo"),
            ("Heineken Las Vegas", "Las Vegas Street Circuit", "Nevada", "USA", "Las Vegas"), ("Singapore Airlines Singapore", "Marina Bay Street Circuit", "Singapore", "Singapore", "Singapore"),
            ("Qatar Airways Qatar", "Lusail International Circuit", "Lusail", "Qatar", "Qatar"), ("Etihad Airways Abu Dhabi", "Yas Marina Circuit", "Abu Dhabi", "United Arab Emirates", "Abu Dhabi"),
            ("Mexico City", "Autodromo Hermanos Rodriguez", "Mexico City", "Mexico", "Mexico City"), ("Tag Heuer British", "Silverstone Circuit", "Silverstone", "Britain", "British"), ("Heineken Dutch", "Circuit Zandvoort", "Zandvoort", "Netherlands", "Dutch"),
        ] {
            assert_eq!(espn(circuit, city, country).place(title), want);
        }
    }
}
