//! The channels a country knows, in the order it knows them: a viewer picking channels sees BBC One first, not the
//! provider's 46 spellings of it. The orders are the broadcasters' own: Sky UK's channel numbers, Australia's
//! free-to-air numbers then Foxtel's guide; America has no one national order, so its networks come first, then the
//! channels TV Guide lists.
//!
//! An entry holds every channel of the provider's list that is it: the plain one first, then its regional versions
//! ("BBC One Wales", "9NOW 9GEM QLD") or a network's local stations. They stay channels of their own, since their
//! programmes differ.

use super::channels::LiveChannel;
use super::find::network_of;
use super::identity::Identities;
use super::{names, rx};
use std::collections::HashMap;

/// A country's line-up: how many of it are its main channels, and its names. After a bar, other names it goes by.
struct Country {
    code: &'static str,
    main: usize,
    names: &'static [&'static str],
}

const COUNTRIES: &[Country] = &[
    Country {
        code: "GB",
        main: 40,
        names: &[
            "BBC One", "BBC Two", "ITV1|ITV", "Channel 4", "Channel 5|5", "Sky One|Sky Max", "Sky Witness",
            "Sky Atlantic", "U&Alibi|Alibi", "U&Gold|Gold", "U&Dave|Dave", "Comedy Central", "Sky Comedy",
            "Sky Documentaries", "BBC Three", "BBC Four", "ITV2", "ITV3", "ITV4", "Film4", "E4", "More4", "Sky Crime",
            "Sky Arts", "Sky History", "Sky Nature", "Discovery|Discovery Channel", "MTV", "5STAR",
            "National Geographic|Nat Geo|National Geo", "Challenge", "U&W|W", "TLC", "S4C", "Quest", "5USA", "Really",
            "U&Drama|Drama", "Sky Mix|Pick|Pick TV", "U&Yesterday|Yesterday",
            // The rest, by Sky's numbers.
            "Comedy Central Extra|ComedyXtra", "ITV Quiz|ITVBe", "4seven", "E4 Extra", "Crime + Investigation",
            "Food Network", "Sky Sci-Fi|Syfy", "True Crime", "True Crime Xtra", "Legend", "Quest Red", "5Drama",
            "5Action", "Investigation Discovery|ID", "Blaze", "GREAT! TV|Great TV Channel", "Discovery Turbo", "DMAX",
            "Discovery History", "Animal Planet", "National Geographic Wild|Nat Geo Wild", "U&Eden|Eden",
            "Discovery Science", "BBC Alba", "Together TV|Together", "PBS America", "BBC Scotland", "Rewind TV",
            "Sky Cinema Premiere", "Sky Cinema Select", "Sky Cinema Hits", "Sky Cinema Greats", "Sky Cinema Animation",
            "Sky Cinema Family", "Sky Cinema Action", "Sky Cinema Comedy", "Sky Cinema Thriller", "Sky Cinema Drama",
            "Sky Cinema Sci-Fi Horror|Sky Cinema Sci-Fi & Horror", "GREAT! Movies", "Legend Xtra|HorrorXtra",
            "GREAT! Action", "GREAT! Mystery", "GREAT! Romance", "Talking Pictures|Talking Pictures TV", "Now 70s",
            "Now 80s", "Now 90s & 00s|Now 90s", "Now Rock", "Sky Sports Main Event", "Sky Sports Premier League",
            "Sky Sports Football", "Sky Sports+", "Sky Sports Cricket", "Sky Sports Golf", "Sky Sports F1",
            "Sky Sports Tennis", "Sky Sports News", "TNT Sports 1", "TNT Sports 2", "TNT Sports 3", "TNT Sports 4",
            "Sky Sports Racing", "Sky Sports Mix", "MUTV", "Premier Sports 1", "Premier Sports 2", "LFC TV", "Racing TV",
            "BBC News", "Sky News", "GB News", "BBC Parliament", "CNN|CNN International", "Bloomberg|Bloomberg TV",
            "CNBC", "Al Jazeera|Al Jazeera English", "Euronews", "France 24", "DW|DW News|DW English", "NHK World",
            "TRT World", "Talk TV", "CBBC|BBC CBBC", "CBeebies|BBC CBeebies", "Sky Kids", "Cartoon Network",
            "Cartoonito", "Boomerang", "Nickelodeon|Nick", "Nicktoons", "Nick Jr.|Nick Junior",
            "Nick Jr. Too|Nick Junior Too", "Disney Channel", "Disney Junior|Disney JR", "Disney XD", "Pop", "Pop Max",
            "Tiny Pop", "BabyTV", "QVC",
        ],
    },
    Country {
        code: "AU",
        main: 28,
        names: &[
            "ABC TV|ABC", "SBS", "Channel 7|Seven", "Channel 9|Nine", "10|Channel 10|Network 10|Ten",
            "ABC Family|ABC TV Plus", "ABC Kids", "ABC Entertains|ABC ME", "ABC News|ABC News Australia",
            "SBS Viceland|SBS2", "SBS World Movies", "SBS Food", "NITV", "SBS WorldWatch", "7two|Channel 7two", "7mate",
            "7Bravo", "7flix", "9Gem", "9Go!", "9Life", "9Rush", "10 Comedy|10 Peach|10 Peach Comedy",
            "10 Drama|10 Bold", "10 Shake|Nickelodeon", "Racing.com", "Gecko TV", "You.tv",
            // Foxtel, by its guide.
            "Foxtel One|Fox One", "Fox8", "Showcase", "Arena", "BBC First", "UKTV|BBC UKTV", "Comedy", "Crime",
            "Universal TV", "Real Life", "LifeStyle", "LifeStyle Food", "LifeStyle Home", "Discovery Channel|Discovery",
            "TLC", "Animal Planet", "Investigation Discovery", "Discovery Turbo", "BoxSets", "Classics",
            "Foxtel Movies Premiere|Movies Premiere", "Foxtel Movies Hits|Movies Hits",
            "Foxtel Movies Family|Movies Family", "Foxtel Movies Action|Movies Action",
            "Foxtel Movies Comedy|Movies Comedy", "Foxtel Movies Drama|Movies Drama",
            "Foxtel Movies Romance|Movies Romance", "Foxtel Movies Greats|Movies Greats", "LMN", "Fox Cricket|Fox Sports 501",
            "Fox League|Fox Sports 502", "Fox Sports 503", "Fox Footy|Fox Sports 504", "Fox Sports 505",
            "Fox Sports 506", "Fox Sports 507|Fox Sports More", "Fox Sports News", "ESPN|ESPN 1", "ESPN2",
            "beIN Sports 1", "beIN Sports 2", "beIN Sports 3", "Sky News|Sky News Australia", "Sky News Extra",
            "Sky News UK", "BBC News", "CNN", "Fox News", "CNBC", "MSNBC|MS NOW", "Bloomberg|Bloomberg TV",
            "Al Jazeera|Al Jazeera NZ", "Channel News Asia|Channel News Asia CNA|CNA", "NHK World-Japan",
            "Sky Racing 1|Sky Racing", "Sky Racing 2", "Sky Thoroughbred Central", "MTV Hits", "CMT", "Club MTV",
            "Nick Music", "DreamWorks|DreamWorks Channel", "TVSN",
        ],
    },
    Country {
        code: "US",
        main: 44,
        names: &[
            "ABC", "CBS|CBS National", "NBC|NBC National", "Fox", "The CW|CW", "PBS", "ION|ION Television|ION TV",
            "Telemundo", "Univision", "MyNetworkTV", "USA Network|USA", "TNT", "TBS", "FX", "FXX", "AMC", "A&E", "Bravo",
            "HBO", "Showtime|Paramount+ with Showtime", "Starz", "Cinemax", "Comedy Central", "Paramount Network",
            "Syfy", "E!|E! Entertainment", "HGTV", "Food Network", "Discovery Channel|Discovery", "TLC",
            "History|History Channel|The History Channel", "National Geographic|Nat Geo", "Lifetime",
            "Hallmark Channel|Hallmark", "Freeform", "truTV", "Turner Classic Movies|TCM", "BBC America", "IFC",
            "Investigation Discovery|ID", "Animal Planet", "OWN|Oprah Winfrey Network", "BET", "TV Land",
            // The rest TV Guide lists, by kind.
            "Magnolia Network", "Travel Channel|Travel", "Science|Science Channel", "Smithsonian|Smithsonian Channel",
            "Motor Trend|Motor Trend Network", "FYI", "VICE|Vice TV", "WE tv", "SundanceTV|Sundance TV", "Oxygen",
            "Pop|Pop Network|Pop TV", "Reelz", "Ovation", "Game Show Network|GSN", "LMN|Lifetime Movies",
            "Hallmark Mystery|Hallmark Movies & Mysteries", "Hallmark Family|Hallmark Drama", "Great American Family",
            "Discovery Life", "Destination America", "American Heroes Channel|American Heroes",
            "Crime & Investigation Network|Crime & Investigation", "National Geographic Wild|Nat Geo Wild",
            "Cooking Channel|Cooking", "Outdoor Channel|Outdoor", "LOGO", "BET Her", "MTV", "MTV2", "VH1", "CMT", "Fuse",
            "HBO Hits|HBO 2", "HBO Drama|HBO Signature", "HBO Comedy", "HBO Movies|HBO Zone", "HBO Family",
            "Cinemax Hits|MoreMax", "ActionMax", "ThrillerMax", "MovieMax", "OuterMax", "Showtime 2",
            "Showtime Showcase", "Showtime Extreme", "SHOxBET", "Showtime Next", "Showtime Women",
            "The Movie Channel", "The Movie Channel Xtra", "Flix", "Starz Edge", "Starz Cinema", "Starz Comedy",
            "Starz InBlack", "Starz Kids & Family", "Starz Encore", "Starz Encore Action", "Starz Encore Classic",
            "Starz Encore Suspense", "Starz Encore Black", "Starz Encore Westerns", "Starz Encore Family", "MGM+",
            "MGM+ Hits", "MGM+ Marquee", "MGM+ Drive-In", "FX Movie Channel|FX Movie|FXM", "CNN", "Fox News|Fox News Channel",
            "MSNBC|MS NOW", "CNBC", "HLN", "Fox Business|Fox Business Network", "Bloomberg|Bloomberg TV", "NewsNation",
            "C-SPAN", "C-SPAN 2", "BBC News", "The Weather Channel|Weather Channel", "Newsmax|Newsmax TV", "ESPN", "ESPN2",
            "ESPNU", "ESPNews|ESPN News", "Fox Sports 1|FS1", "Fox Sports 2|FS2", "CBS Sports Network",
            "NFL Network", "NBA TV", "MLB Network", "NHL Network", "Big Ten Network", "SEC Network", "ACC Network",
            "Tennis Channel|The Tennis Channel", "Golf Channel|Golf", "FanDuel TV", "Disney Channel|Disney", "Disney Junior",
            "Disney XD", "Nickelodeon|Nick", "Nick Jr.", "Nicktoons", "TeenNick", "Cartoon Network", "Boomerang",
            "Discovery Family", "Universal Kids", "PBS Kids",
        ],
    },
    Country {
        code: "NZ",
        main: 9,
        names: &[
            "TVNZ 1", "TVNZ 2", "Three|TV3", "Bravo", "Eden", "Rush", "TVNZ Duke|Duke", "Whakaata Maori|Maori TV", "Sky Open|Prime",
            "Sky 5", "Vibe", "Sky Arts", "Sky Movies Premiere", "Sky Sport 1", "Sky Sport 2", "Sky Sport 3",
        ],
    },
    Country {
        code: "CA",
        main: 16,
        names: &[
            "CBC", "CTV", "Global", "Citytv|City", "CTV 2|CTV Two", "Crave 1", "Showcase", "W Network", "CTV Drama",
            "CTV Comedy", "CTV Sci-Fi", "HGTV Canada|HGTV", "Food Network Canada|Food Network", "Discovery Canada|Discovery",
            "History Canada|History", "TVO", "CBC News Network|CBC News", "CTV News Channel|CTV News", "CP24", "BNN Bloomberg",
            "TSN 1|TSN1", "TSN 2|TSN2", "TSN 3|TSN3", "TSN 4|TSN4", "TSN 5|TSN5", "Sportsnet One", "Sportsnet Ontario",
            "Sportsnet East", "Sportsnet West", "Sportsnet Pacific", "Sportsnet 360", "YTV", "Treehouse",
        ],
    },
];

/// One known channel, and which of the provider's are it (places in the channel list), the one to show first.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: &'static str,
    pub region: &'static str,
    /// One of its country's main channels.
    pub main: bool,
    pub channels: Vec<usize>,
}

#[derive(Default)]
pub struct Lineup {
    pub entries: Vec<Entry>,
    /// By place in the channel list: its entry.
    at: HashMap<usize, usize>,
}

impl Lineup {
    /// Where a channel comes in its country's line-up, and whether it is the version to show.
    pub fn place(&self, channel: usize) -> Option<(usize, &Entry, bool)> {
        let e = *self.at.get(&channel)?;
        Some((e, &self.entries[e], self.entries[e].channels[0] == channel))
    }
}

rx!(timeshift, r"(?i)\+\s?\d\b");

/// The regions and cities broadcasters end a channel's name with, and the ones whose version is shown for the rest.
fn places(code: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match code {
        "GB" => (
            &[
                "london", "scotland", "scot", "wales", "ni", "northern", "ireland", "north", "south", "east", "west", "w",
                "midlands", "yorkshire", "yorks", "yk", "li", "lincolnshire", "cumbria", "cam", "cambridge", "oxford",
                "island", "islands",
            ],
            &["london"],
        ),
        "AU" => (
            &[
                "sydney", "melbourne", "brisbane", "adelaide", "perth", "hobart", "darwin", "canberra", "nsw", "vic",
                "qld", "sa", "wa", "tas", "nt", "act", "gold", "coast", "lismore", "newcastle", "national", "regional",
            ],
            &["sydney", "nsw", "national"],
        ),
        _ => (&[], &[]),
    }
}

/// "9NOW 9GEM QLD" → "9gem": a name without the broadcaster's app before it and the region after it.
fn without_place(name: &str, code: &str) -> Option<String> {
    split_place(name, code).map(|s| s.0)
}

/// [`without_place`], and the region that came off.
fn split_place(name: &str, code: &str) -> Option<(String, String)> {
    let regions = places(code).0;
    let words = names::words(name);
    let all: Vec<&str> = words.split_whitespace().collect();
    let app = code == "AU" && all.len() > 1 && matches!(all[0], "9now" | "7now" | "7plus" | "10play");
    let (start, mut end) = (usize::from(app), all.len());
    while end > start + 1 && regions.contains(&all[end - 1]) {
        end -= 1;
        // "Channel Islands" is a place, "Discovery Channel" isn't.
        if all[end].starts_with("island") && end > start + 1 && all[end - 1] == "channel" {
            end -= 1;
        }
    }
    (app || end < all.len()).then(|| (names::key(&all[start..end].join(" ")), all[end..].join(" ")))
}

/// Which channel of the line-up a name is and whose version of it, in words two lists would agree on: "9NOW CHANNEL 9
/// (QLD)" and a guide's "9 Brisbane" are both Channel 9 in Brisbane. A name without a place is the capital's.
pub fn version(name: &str, code: &str) -> Option<(&'static str, String)> {
    // Only where channels have regional versions: elsewhere their names already say it all.
    let country = COUNTRIES.iter().find(|c| c.code == code && !places(code).0.is_empty())?;
    let name = names::clean(name);
    if timeshift().is_match(&name) {
        return None;
    }
    let entry = |key: &str| {
        let is = |n: &&&str| n.split('|').any(|n| names::key(n) == key);
        country.names.iter().find(is).and_then(|n| n.split('|').next())
    };
    let home = places(code).1.first().copied().unwrap_or("");
    if let Some(e) = entry(&names::key(&name)) {
        return Some((e, home.to_string()));
    }
    let (key, place) = split_place(&name, code)?;
    let place = match (code, place.as_str()) {
        (_, "") | ("AU", "nsw" | "national" | "newcastle" | "lismore" | "act" | "canberra" | "regional") => home,
        ("AU", "vic") => "melbourne",
        ("AU", "qld" | "gold coast") => "brisbane",
        ("AU", "sa") => "adelaide",
        ("AU", "wa") => "perth",
        ("AU", "tas") => "hobart",
        ("AU", "nt") => "darwin",
        (_, p) => p,
    };
    Some((entry(&key)?, place.to_string()))
}

/// Which version of a channel stands for it, best first: its own plain name, then the capital's.
fn plainness(c: &LiveChannel, exact: bool, code: &str) -> (bool, bool, std::cmp::Reverse<usize>) {
    // New York's stations are the networks' own.
    const FLAGSHIPS: &[&str] = &["WABC", "WCBS", "WNBC", "WNYW", "WPIX", "WNET", "WNJU", "WXTV"];
    let words = names::words(&c.name);
    let capital = places(code).1.iter().any(|p| words.ends_with(&format!(" {p} ")))
        || FLAGSHIPS.iter().any(|f| c.key.ends_with(&format!(":call:{f}")));
    (!exact, !capital, std::cmp::Reverse(c.copies.len()))
}

/// Joins the provider's channels to the line-ups. A channel only the line-up can name ("BBC 1", which the catalogue
/// has several of) gets the logo and guide its entry's identity has.
pub fn build(channels: &mut [LiveChannel], identities: &Identities) -> Lineup {
    let mut out = Lineup::default();
    for country in COUNTRIES {
        let first = out.entries.len();
        let mut by_key: HashMap<String, usize> = HashMap::new();
        for (i, names) in country.names.iter().enumerate() {
            let main = i < country.main;
            let name = names.split('|').next().unwrap_or(names);
            out.entries.push(Entry { name, region: country.code, main, channels: Vec::new() });
            for n in names.split('|') {
                by_key.entry(names::key(n)).or_insert(first + i);
            }
        }
        let mut found: Vec<Vec<(usize, bool)>> = vec![Vec::new(); country.names.len()];
        for (i, c) in channels.iter().enumerate().filter(|(_, c)| &*c.region == country.code) {
            // An hour behind isn't the channel itself.
            if timeshift().is_match(&c.name) || c.side_feed.is_some() {
                continue;
            }
            let own = [names::key(&c.name), c.key.rsplit(':').next().unwrap_or("").to_string()];
            let exact = own.iter().find_map(|k| by_key.get(k));
            let station = || by_key.get(&names::key(network_of(c)?));
            let version = || by_key.get(&without_place(&c.name, country.code)?);
            if let Some(e) = exact.copied().or_else(|| station().or_else(version).copied()) {
                found[e - first].push((i, exact.is_some()));
            }
        }
        for (n, mut list) in found.into_iter().enumerate() {
            list.sort_by_key(|&(i, exact)| (plainness(&channels[i], exact, country.code), i));
            let identity = country.names[n].split('|').find_map(|name| identities.named(name, country.code));
            for &(i, _) in &list {
                let c = &mut channels[i];
                if let Some(id) = identity.filter(|_| c.identity.is_none() && !c.key.contains(":call:")) {
                    c.identity = Some(id.id.clone());
                    c.logo = id.logo.clone().or(c.logo.take());
                    if !c.guides.contains(&id.id) {
                        c.guides.push(id.id.clone());
                    }
                }
                out.at.insert(i, first + n);
            }
            out.entries[first + n].channels = list.into_iter().map(|l| l.0).collect();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::channels::{self, Row};
    use super::*;

    fn lineup(rows: &[(&str, &str)]) -> channels::Channels {
        let rows: Vec<Row> = rows
            .iter()
            .map(|(name, category)| Row { id: name.to_string(), name: name.to_string(), category: category.to_string(), ..Default::default() })
            .collect();
        channels::build(&rows, &Identities::default())
    }
    fn entry(all: &channels::Channels, name: &str, region: &str) -> Vec<String> {
        let e = all.lineup.entries.iter().find(|e| e.name == name && e.region == region).unwrap();
        e.channels.iter().map(|&i| all.channels[i].name.clone()).collect()
    }

    #[test]
    fn regional_versions_are_one_entry_with_the_plain_one_first() {
        let all = lineup(&[
            ("UK: BBC ONE WALES", "UK| ENTERTAINMENT"),
            ("UK: BBC 1 HD", "UK| ENTERTAINMENT"),
            ("UK: BBC ONE LONDON", "UK| ENTERTAINMENT"),
            ("UK: BBC ONE CHANNEL ISLANDS", "UK| ENTERTAINMENT"),
            ("UK: ITV1 +1", "UK| ENTERTAINMENT"),
            ("AU: 9NOW 9GEM QLD", "AU| ENTERTAINMENT"),
            ("AU: 9NOW 9GEM NSW", "AU| ENTERTAINMENT"),
        ]);
        let bbc = entry(&all, "BBC One", "GB");
        assert_eq!((bbc.len(), names::key(&bbc[0]), names::key(&bbc[1])), (4, "bbc1".into(), "bbc1london".into()), "{bbc:?}");
        assert!(entry(&all, "ITV1", "GB").is_empty(), "an hour behind isn't ITV1");
        let gem = entry(&all, "9Gem", "AU");
        assert_eq!((gem.len(), names::key(&gem[0])), (2, "9now9gemnsw".into()), "{gem:?}");
    }

    #[test]
    fn two_lists_agree_on_a_citys_version() {
        let same = [("AU: 9NOW CHANNEL 9 (QLD) ᴿᴬᵂ", "9 Brisbane"), ("AU: 9NOW 9GO! (NSW)", "9Go! Sydney"), ("AU: CHANNEL7 SYDNEY HD", "7 Sydney"), ("AU: 7MATE MELBOURNE", "7mate Melbourne"), ("AU: ABC KIDS NATIONAL", "ABC Kids Sydney")];
        for (stream, guide) in same {
            assert!(version(stream, "AU").is_some(), "{stream}");
            assert_eq!(version(stream, "AU"), version(guide, "AU"), "{stream} and {guide}");
        }
        assert_ne!(version("AU: 9NOW CHANNEL 9 (QLD)", "AU"), version("9 Sydney", "AU"));
        assert_eq!(version("AU: BONDI VET HD", "AU"), None);
    }

    #[test]
    fn a_networks_stations_are_its_entry() {
        let all = lineup(&[
            ("US: ABC 7 KABC LOS ANGELES", "US| ABC"),
            ("US: ABC 7 WABC NEW YORK", "US| ABC"),
            ("US: ABC FAMILY CLASSICS", "US| ENTERTAINMENT"),
        ]);
        let abc = entry(&all, "ABC", "US");
        assert_eq!(abc.len(), 2, "{abc:?}");
        assert!(abc[0].to_uppercase().contains("WABC"), "{abc:?}");
    }

    #[test]
    fn a_name_is_in_one_place_of_a_countrys_lineup() {
        for c in COUNTRIES {
            let mut seen = std::collections::HashSet::new();
            for entry in c.names {
                let keys: std::collections::HashSet<_> = entry.split('|').map(names::key).collect();
                assert!(keys.into_iter().all(|k| seen.insert(k)), "{entry} is twice in {}", c.code);
            }
            assert!(c.main < c.names.len());
        }
    }
}
