//! Sporting events, and whether a slot's name or a programme's title means one. Times come from the schedule;
//! what a slot says about its own time is only a hint.

use super::{names, rx};
use serde::{Deserialize, Serialize};

pub const MINUTE: i64 = 60_000;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;

/// How a sport's schedule is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Many games at once (NBA).
    League,
    /// One event at a time, a weekend of sessions (motorsport).
    Meeting,
    /// Series and tournaments everywhere, some matches over days (cricket).
    Series,
    /// One competition over days, with many matches or rounds inside it (tennis, golf).
    Tournament,
}

/// A sport a profile can follow (the `followedSports` setting holds the keys).
pub struct Sport {
    pub key: &'static str,
    pub label: &'static str,
    /// ESPN's `sports/<path>/scoreboard`, for the sports read from there.
    pub espn: Option<&'static str>,
    pub shape: Shape,
    /// Its league's logo and colour (`rrggbb`), for a picker and for games whose sides have none.
    pub logo: Option<&'static str>,
    pub colour: &'static str,
}

const fn sport(key: &'static str, label: &'static str, espn: Option<&'static str>, shape: Shape) -> Sport {
    Sport { key, label, espn, shape, logo: None, colour: "2e3a46" }
}

impl Sport {
    /// The part of a picker it's in.
    pub fn group(&self) -> &'static str {
        match self.key {
            "nba" | "nbl" | "wnba" | "ncaab" => "Basketball",
            "f1" | "motogp" | "indycar" | "nascar" => "Motorsport",
            "cricket" | "afl" | "nrl" | "rugby" => "Cricket, AFL and rugby",
            "nfl" | "ncaaf" | "nhl" | "mlb" => "American football, hockey and baseball",
            "ufc" | "pfl" | "boxing" | "wwe" => "Fighting",
            "tennis" | "golf" | "darts" | "snooker" => "Tennis, golf and more",
            _ => "Football",
        }
    }

    /// A fight card: one event of many bouts.
    pub fn is_card(&self) -> bool {
        matches!(self.key, "ufc" | "pfl")
    }

    /// `logo` is a path under [`LOGOS`], one of jaskTV's own ([`drawn`]), or a whole address.
    const fn look(self, logo: &'static str, colour: &'static str) -> Sport {
        Sport { logo: if logo.is_empty() { None } else { Some(logo) }, colour, ..self }
    }

    /// Written "Away at Home", as American leagues are; elsewhere "Home v Away".
    pub fn away_first(&self) -> bool {
        matches!(self.key, "nba" | "wnba" | "nfl" | "nhl" | "mlb" | "ncaab" | "ncaaf")
    }

    /// Whether a viewer can follow teams of it, and it has a table to show.
    pub fn has_teams(&self) -> bool {
        // Several competitions together have no one table; a cup's sides change every round.
        self.espn.is_some_and(|p| !p.contains(','))
            && self.shape == Shape::League
            && !self.is_card()
            && !matches!(self.key, "ncaab" | "ncaaf" | "facup")
    }
}

/// Where the logo paths above are; ESPN's teams' logos are there too.
pub const LOGOS: &str = "https://a.espncdn.com/i/";

/// ESPN's drawn icons, for sports without a league's logo.
macro_rules! drawn {
    ($name:literal) => { concat!("https://a.espncdn.com/redesign/assets/img/icons/", $name, ".png") };
}
/// jaskTV's own marks, by the name after "drawn/": for the sports that are no league's, so have no logo.
pub fn drawn(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "cricket.png" => include_bytes!("marks/cricket.png"),
        "rugby.png" => include_bytes!("marks/rugby.png"),
        "tennis.png" => include_bytes!("marks/tennis.png"),
        "golf.png" => include_bytes!("marks/golf.png"),
        _ => return None,
    })
}
/// Wikimedia Commons, in the public domain.
const MOTOGP: &str = "https://thumb.wikimedia.org/wikipedia/commons/thumb/f/f9/MotoGP_logo_%282024%29.svg/500px-MotoGP_logo_%282024%29.svg.png";

pub const SPORTS: &[Sport] = &[
    sport("nba", "NBA", Some("basketball/nba"), Shape::League).look("teamlogos/leagues/500-dark/nba.png", "1d428a"),
    sport("nbl", "NBL", Some("basketball/nbl"), Shape::League).look("teamlogos/leagues/500-dark/nbl.png", "7a3410"),
    sport("wnba", "WNBA", Some("basketball/wnba"), Shape::League).look("teamlogos/leagues/500-dark/wnba.png", "7a2c08"),
    sport("ncaab", "College basketball", Some("basketball/mens-college-basketball"), Shape::League).look(drawn!("NCAASports_MensBasketball"), "0a2f5c"),
    sport("cricket", "Cricket", None, Shape::Series).look("drawn/cricket.png", "1e6b3a"),
    sport("afl", "AFL", Some("australian-football/afl"), Shape::League).look("teamlogos/leagues/500-dark/afl.png", "0b2a4a"),
    sport("nrl", "NRL", Some("rugby-league/3"), Shape::League).look("teamlogos/leagues/500-dark/nrl.png", "0b5e2b"),
    // The English Premiership, Super Rugby, the URC, the Champions Cup and the Six Nations.
    sport("rugby", "Rugby union", Some("rugby/267979,rugby/242041,rugby/270557,rugby/271937,rugby/180659"), Shape::League).look("drawn/rugby.png", "234a3a"),
    sport("f1", "Formula 1", None, Shape::Meeting).look("teamlogos/leagues/500-dark/f1.png", "b0120a"),
    sport("motogp", "MotoGP", None, Shape::Meeting).look(MOTOGP, "8e1218"),
    sport("indycar", "IndyCar", Some("racing/irl"), Shape::Meeting).look("espn/teamlogos/500/indycar_series.png", "1b3f8b"),
    sport("nascar", "NASCAR", Some("racing/nascar-premier"), Shape::Meeting).look(drawn!("ESPN-icon-NASCAR"), "13306b"),
    sport("epl", "Premier League", Some("soccer/eng.1"), Shape::League).look("leaguelogos/soccer/500-dark/23.png", "3d195b"),
    sport("ucl", "Champions League", Some("soccer/uefa.champions"), Shape::League).look("leaguelogos/soccer/500-dark/2.png", "0a1a5c"),
    sport("europa", "Europa League", Some("soccer/uefa.europa"), Shape::League).look("leaguelogos/soccer/500-dark/2310.png", "7a3a05"),
    sport("efl", "EFL Championship", Some("soccer/eng.2"), Shape::League).look("leaguelogos/soccer/500-dark/24.png", "1a2f6b"),
    sport("facup", "FA Cup", Some("soccer/eng.fa"), Shape::League).look("leaguelogos/soccer/500-dark/40.png", "7a0f16"),
    sport("laliga", "La Liga", Some("soccer/esp.1"), Shape::League).look("leaguelogos/soccer/500-dark/15.png", "7a1d1a"),
    sport("bundesliga", "Bundesliga", Some("soccer/ger.1"), Shape::League).look("leaguelogos/soccer/500-dark/10.png", "8a0610"),
    sport("seriea", "Serie A", Some("soccer/ita.1"), Shape::League).look("leaguelogos/soccer/500-dark/12.png", "0a3f8a"),
    sport("ligue1", "Ligue 1", Some("soccer/fra.1"), Shape::League).look("leaguelogos/soccer/500-dark/9.png", "17324a"),
    sport("spfl", "Scottish Premiership", Some("soccer/sco.1"), Shape::League).look("leaguelogos/soccer/500-dark/45.png", "1c2f55"),
    sport("aleague", "A-League Men", Some("soccer/aus.1"), Shape::League).look("leaguelogos/soccer/500-dark/1308.png", "2e3a46"),
    sport("mls", "MLS", Some("soccer/usa.1"), Shape::League).look("leaguelogos/soccer/500-dark/19.png", "12305c"),
    sport("saudi", "Saudi Pro League", Some("soccer/ksa.1"), Shape::League).look("leaguelogos/soccer/500-dark/2488.png", "0e4a3a"),
    sport("wsl", "Women's Super League", Some("soccer/eng.w.1"), Shape::League).look("leaguelogos/soccer/500-dark/2314.png", "4a1550"),
    sport("nfl", "NFL", Some("football/nfl"), Shape::League).look("teamlogos/leagues/500-dark/nfl.png", "013369"),
    sport("ncaaf", "College football", Some("football/college-football"), Shape::League).look(drawn!("NCAASports_Football"), "0a2f5c"),
    sport("nhl", "NHL", Some("hockey/nhl"), Shape::League).look("teamlogos/leagues/500-dark/nhl.png", "2b2b2b"),
    sport("mlb", "MLB", Some("baseball/mlb"), Shape::League).look("teamlogos/leagues/500-dark/mlb.png", "041e42"),
    sport("tennis", "Tennis", Some("tennis/atp,tennis/wta"), Shape::Tournament).look("drawn/tennis.png", "3f5c12"),
    sport("golf", "Golf", Some("golf/pga,golf/eur,golf/lpga,golf/liv"), Shape::Tournament).look("drawn/golf.png", "1d5c34"),
    sport("ufc", "UFC", Some("mma/ufc"), Shape::League).look("teamlogos/leagues/500-dark/ufc.png", "7a0a0a"),
    sport("pfl", "PFL", Some("mma/pfl"), Shape::League).look("teamlogos/leagues/500/pfl.png", "1a2550"),
    // Without a schedule: only what the provider names a slot for, on its day.
    sport("boxing", "Boxing", None, Shape::Series).look(drawn!("ESPN-icon-boxing"), "7a1f1f"),
    sport("wwe", "WWE", None, Shape::Series).look("teamlogos/leagues/500-dark/wwe.png", "3a0a0a"),
    sport("darts", "Darts", None, Shape::Series).look(drawn!("ESPN-icon-darts"), "6b1a1a"),
    sport("snooker", "Snooker", None, Shape::Series).look(drawn!("ESPN-icon-snooker"), "14502c"),
];

pub fn sport_by_key(key: &str) -> Option<&'static Sport> {
    SPORTS.iter().find(|s| s.key == key)
}

/// One side of a game, with every name a provider might write for it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Side {
    pub names: Vec<String>,
    #[serde(default)]
    pub logo: Option<String>,
    /// `rrggbb`
    #[serde(default)]
    pub colour: Option<String>,
    #[serde(default)]
    pub short: Option<String>,
    /// A team's city. Teams of many sports share it, so it only counts beside the sport's name.
    #[serde(default)]
    pub place: Option<String>,
    /// `sport:number`, as [`super::schedule::teams`] gives it, for telling a followed team's games.
    #[serde(default)]
    pub id: Option<String>,
    /// As the schedule writes it ("108", "14/0"), once the event has started.
    #[serde(default)]
    pub score: Option<String>,
    /// The score of each period so far.
    #[serde(default)]
    pub periods: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SportEvent {
    pub id: String,
    pub sport: String,
    pub league: String,
    pub title: String,
    pub sides: Vec<Side>,
    pub start: i64,
    pub end: Option<i64>,
    /// The schedule says it is being played.
    pub live: bool,
    pub finished: bool,
    /// Networks the schedule names (ESPN: the US ones).
    pub broadcasters: Vec<String>,
    /// For events without two sides: a name must hold one of every group ("Las Vegas"; "practice", "fp1").
    pub word_groups: Vec<Vec<String>>,
    pub league_logo: Option<String>,
    /// Events that belong together: a race weekend's sessions, a Test's days.
    pub meeting: Option<String>,
    /// Which part this is: "Qualifying", "2nd Test · Day 3".
    pub session: Option<String>,
    /// The playoff series or cup round, where a league has one.
    pub group: Option<String>,
    /// A match over several days: when its first day starts, and how many it has.
    pub first_day: Option<i64>,
    pub days: u32,
    /// How far through it is, or how it ended: "4th, 2:41", "Day 1, 4.2 overs", "Final".
    pub stage: Option<String>,
    /// Being played, late on, with little between the sides.
    pub close: bool,
    /// The game's best performers: what in, then each side's ("Points", "A Player, 31", "B Player, 34").
    pub leaders: Vec<[String; 3]>,
    /// On for the whole of its days: the schedule gives no times.
    pub all_day: bool,
    /// Where it's played, and a picture of it once core has one ([`super::schedule`] knows where some are).
    pub venue: Option<String>,
    pub photo: Option<String>,
    #[serde(skip)]
    pub photos: Vec<String>,
    /// A match few follow (cricket's feed has them all): only listed when there is a way to watch it.
    pub minor: bool,
}

/// Without a live flag from the schedule, an event is over this long after its start.
const PLAY_WINDOW: i64 = 5 * HOUR;

impl SportEvent {
    /// Marks an event over once its time has passed. One flagged live is still on, however late it runs.
    pub fn settle(&mut self, now: i64) {
        if self.all_day {
            return;
        }
        // A Test's day is as long as it says; anything else's end may only be a guess.
        let most = if self.days > 1 { i64::MAX } else { self.start + PLAY_WINDOW };
        let end = self.end.unwrap_or(i64::MAX).min(most);
        self.finished |= !self.live && now >= end;
    }

    /// What was said of it is from a while ago: whether it's on goes by the clock, and how one that has ended since
    /// went isn't known.
    pub fn doubt(&mut self, now: i64) {
        if self.finished {
            return;
        }
        (self.live, self.close) = (false, false);
        if let (Some(first), Some(end), true) = (self.first_day, self.end, self.days > 1 && !self.all_day) {
            // A Test: the day's play that is on or next. It's over after the last one.
            let (long, last) = (end - self.start, i64::from(self.days) - 1);
            let day = (0..last).find(|d| now < first + d * DAY + long).unwrap_or(last);
            // Stumps may already have made it the next day's.
            self.start = self.start.max(first + day * DAY);
            self.end = Some(self.start + long);
        }
        self.settle(now);
        if self.finished {
            self.stage = None;
            self.leaders.clear();
            for s in &mut self.sides {
                s.score = None;
                s.periods.clear();
            }
        }
    }

    /// On air (call [`Self::settle`] first): from ten minutes before the start.
    pub fn on(&self, now: i64) -> bool {
        !self.finished && (self.live || (!self.all_day && now >= self.start - 10 * MINUTE))
    }

    pub fn shape(&self) -> Shape {
        sport_by_key(&self.sport).map_or(Shape::League, |s| s.shape)
    }
}

/// Names a team goes by: "Adelaide Strikers Women" is also written "Adelaide Strikers". Short codes collide
/// across sports ("BOS"), so none are used.
pub fn variants<'a>(given: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in given.into_iter().map(str::trim).filter(|n| n.chars().count() >= 3 && *n != "null") {
        let bare = [" Women", " Men", " W"].iter().fold(name, |n, end| n.strip_suffix(end).unwrap_or(n));
        for n in [name, bare] {
            let code = n.contains('-') && n.len() <= 5;
            if !code && !out.iter().any(|o| o == n) {
                out.push(n.to_string());
            }
        }
    }
    out
}

/// An event's names, ready to look for in many texts.
pub struct Wanted {
    groups: Vec<Vec<String>>,
    places: Vec<String>,
    /// What a guide shortens the sides to: "Sixers v Heat".
    nicknames: Vec<String>,
    /// Or the rest of their names: "Hobart v Melbourne Stars".
    towns: Vec<String>,
    /// And their league: "BBL".
    league: Option<String>,
    /// Which match and day of a series it is, by their numbers: " 2nd test ", " day 4 ".
    parts: Vec<String>,
    two_sided: bool,
    /// Which of a club's or country's sides it is, for the sports where they share a name. None: the sport has no such.
    squad: Option<Squad>,
}

/// England and England Women can play India on the same day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Squad {
    women: bool,
    /// "Under 21".
    under: Option<u32>,
}

impl Squad {
    /// By the words ([`names::words`]) of a name.
    fn of(words: &str) -> Squad {
        let any = |all: &[&str]| all.iter().any(|w| words.contains(w));
        let mut last = "";
        let mut under = None;
        for w in words.split_whitespace() {
            // "U21", "U-21" and "Under 21".
            let years = w.strip_prefix('u').filter(|y| !y.is_empty()).or((last == "u" || last == "under").then_some(w));
            under = under.or(years.and_then(|y| y.trim_end_matches('s').parse().ok()).filter(|y| (15..=23).contains(y)));
            last = w;
        }
        Squad { women: any(&[" women ", " womens ", " ladies ", " w v ", " w vs ", " w t20 "]), under }
    }

    fn playing(event: &SportEvent) -> Option<Squad> {
        let alone = ["tennis", "golf", "ufc", "pfl", "boxing", "wwe", "darts", "snooker"].contains(&event.sport.as_str());
        if event.sides.len() < 2 || alone {
            return None;
        }
        let names = event.sides.iter().flat_map(|s| s.names.iter().map(String::as_str)).chain([event.title.as_str(), event.league.as_str()]);
        let mut squad = Squad::of(&names.map(names::words).collect::<String>());
        let league = names::words(&event.league);
        squad.women |= matches!(event.sport.as_str(), "wsl" | "wnba") || [" wnba ", " nwsl ", " wsl ", " wpl ", " wbbl ", " wncl ", " liga f "].iter().any(|l| league.contains(l));
        Some(squad)
    }
}

impl Wanted {
    pub fn new(event: &SportEvent) -> Self {
        let words = |names: &Vec<String>| {
            // Under three letters is too short to mean anything.
            names.iter().map(|n| names::words(n)).filter(|w| w.len() >= 5).collect::<Vec<_>>()
        };
        let two_sided = event.sides.len() >= 2;
        let groups = if two_sided {
            event.sides.iter().map(|s| words(&s.names)).collect()
        } else {
            event.word_groups.iter().map(words).collect()
        };
        let mut places: Vec<String> = event.sides.iter().filter_map(|s| s.place.as_deref()).map(names::words).collect();
        places.dedup();
        if places.len() != event.sides.len() {
            places.clear(); // one city's derby, or a side without one
        }
        let mut nicknames: Vec<String> = event.sides.iter().filter_map(nickname).collect();
        if nicknames.len() != event.sides.len() {
            nicknames.clear(); // one side is a country, or has no other name
        }
        let mut towns: Vec<String> = event.sides.iter().filter_map(town).collect();
        towns.dedup();
        if nicknames.is_empty() || towns.len() != event.sides.len() {
            towns.clear();
        }
        let initials: String = event.league.split_whitespace().filter_map(|w| w.chars().next()).filter(|c| c.is_alphabetic()).collect();
        let league = (initials.chars().count() >= 3).then(|| names::words(&initials));
        // "16th Match (N)" is any league's: only an international says which kind of match it is.
        let part = |p: &str| names::words(p.split('(').next().unwrap_or(p)).replace(" t20i ", " t20 ");
        let mut parts: Vec<String> = event.session.iter().flat_map(|s| s.split(" · ")).map(part).collect();
        if !parts.first().is_some_and(|p| numbered_match().is_match(p)) {
            parts.clear();
        }
        Wanted { groups, places, nicknames, towns, league, parts, two_sided, squad: Squad::playing(event) }
    }

    /// What a side is also called by a text that names the sport.
    fn shorter(&self, side: usize) -> impl Iterator<Item = &String> {
        [&self.places, &self.nicknames, &self.towns].into_iter().filter_map(move |all| all.get(side)).filter(|p| p.len() >= 5)
    }

    /// Whether the text says it is another of the sides that share these names: the women's, or an age group's.
    fn other_squad(&self, words: &str) -> bool {
        let said = Squad::of(words);
        self.squad.is_some_and(|s| (said.women && !s.women) || (said.under.is_some() && said.under != s.under))
    }

    /// Whether the text says it is this very side, where the event's isn't the first one its names mean.
    pub fn same_squad(&self, words: &str) -> bool {
        self.squad.is_some_and(|s| (s.women || s.under.is_some()) && Squad::of(words) == s)
    }

    /// Whether a guide's title is only the league's initials ("BBL"), whichever game it is.
    pub fn is_league(&self, words: &str) -> bool {
        self.league.as_deref().is_some_and(|l| words.trim().trim_start_matches("live ").trim() == l.trim())
    }

    /// Whether a programme that names no sides says it is this match of the series, and this day of it.
    pub fn is_part(&self, title: &str, about: &str) -> bool {
        let said = format!("{title}{about}").replace(" t20i ", " t20 ");
        let women = self.squad.is_some_and(|s| s.women);
        self.two_sided && !self.parts.is_empty() && self.parts.iter().all(|p| said.contains(p.as_str())) && !self.other_squad(&said) && Squad::of(&said).women == women
    }

    /// Whether what a guide says of a programme ([`about_words`]) names both sides, close together: "Alpha host Beta",
    /// "between Alpha and Beta". Told of several games, it's about none of them.
    pub fn told(&self, title: &str, about: &str, of_sport: bool) -> bool {
        if !self.in_title(about, of_sport) || self.other_squad(title) {
            return false;
        }
        let words: Vec<&str> = about.split_whitespace().collect();
        // The side named from a word on, and where its name ends.
        let side = |at: usize| {
            let ends = self.groups.iter().enumerate().flat_map(|(i, g)| g.iter().chain(self.shorter(i).filter(|_| of_sport)).map(move |n| (i, n)));
            let ends = ends.filter(|(_, n)| n.split_whitespace().enumerate().all(|(k, w)| words.get(at + k) == Some(&w)));
            ends.map(|(i, n)| (at + n.split_whitespace().count(), i)).max()
        };
        let versus = |w: &&&str| matches!(**w, "v" | "vs");
        let (mut found, mut marks, mut from) = (false, 0, 0);
        for at in 0..words.len() {
            // Past a name of two words: its second is no side again.
            let Some((end, one)) = (at >= from).then(|| side(at)).flatten() else { continue };
            from = end;
            let next = (end..words.len().min(end + 5)).find_map(|n| side(n).map(|(_, other)| (n, other)));
            let Some((n, _)) = next.filter(|(_, other)| *other != one) else { continue };
            let gap = &words[end..n];
            let between = || at > 0 && matches!(words[at - 1], "between" | "zwischen" | "entre" | "tra" | "mellem" | "mellan" | "mellom" | "tussen");
            let list = gap.iter().any(|w| matches!(*w, "and" | "or" | "und" | "et" | "y" | "e" | "og" | "och" | "en"));
            if !gap.contains(&"|") && (!list || between()) {
                found = true;
                marks += gap.iter().filter(versus).count();
            }
        }
        found && words.iter().filter(versus).count() == marks
    }

    /// Whether the text ([`names::words`]) names every side, or every word group.
    pub fn named_in(&self, text: &str) -> bool {
        !self.groups.is_empty() && self.groups.iter().all(|g| g.iter().any(|w| text.contains(w.as_str())))
    }

    /// Whether a guide's title ([`title_words`]) names both sides. One that names the sport too may give their
    /// cities: "San Antonio vs New York - NBA Season".
    pub fn in_title(&self, words: &str, of_sport: bool) -> bool {
        let side = |(i, g): (usize, &Vec<String>)| {
            g.iter().any(|w| words.contains(w.as_str()))
                || (of_sport && self.shorter(i).any(|p| words.contains(p.as_str())))
        };
        self.two_sided && !self.other_squad(words) && self.groups.iter().enumerate().all(side)
    }
}

/// A club's name without its last word: "Hobart Hurricanes" is "Hobart" too.
fn town(side: &Side) -> Option<String> {
    let name = side.names.iter().max_by_key(|n| n.len())?;
    let (town, _) = name.strip_suffix(" Women").unwrap_or(name).rsplit_once(' ')?;
    Some(names::words(town)).filter(|w| w.len() >= 5)
}

/// The last word of a club's name, where it isn't a country's: "Sydney Sixers" is "Sixers" to a guide.
fn nickname(side: &Side) -> Option<String> {
    let name = side.names.iter().map(String::as_str).min_by_key(|n| n.len())?;
    if side.names.iter().any(|n| Some(n.as_str()) == side.place.as_deref()) || side.place.is_none() {
        return None;
    }
    let last = name.split_whitespace().skip(1).last()?;
    let common = ["united", "city", "women", "men", "town", "club", "eleven"].contains(&last.to_lowercase().as_str());
    (!common).then(|| names::words(last)).filter(|w| w.len() >= 5)
}

rx!(numbered_match, r"^ \d+(st|nd|rd|th) (test|t20|odi) $");

/// The most of a description that is kept: which game it is comes first.
const ABOUT: usize = 200;

/// What a guide says of a programme, as [`title_words`], with a "|" where a sentence or a part of one ends: names on
/// either side of one don't belong together.
pub fn about_words(text: &str) -> String {
    let mut out = String::from(" ");
    let mut from = 0;
    for (i, c) in text.char_indices() {
        let to = i + c.len_utf8();
        let next = text[to..].chars().next();
        // Not the stop of "St. Louis" or "vs.".
        let short = || text[from..i].rsplit(' ').next().is_some_and(|w| w.chars().count() <= 2);
        let ends = match c {
            '.' | '!' | '?' => next.is_none_or(char::is_whitespace) && !(c == '.' && short()),
            ',' | ';' | ':' => next.is_none_or(char::is_whitespace),
            '(' | ')' | '\n' => true,
            _ => false,
        };
        if ends || to == text.len() {
            let part = title_words(&text[from..to]);
            if !part.trim().is_empty() {
                if out.len() > 1 {
                    out.push_str("| ");
                }
                out.push_str(part.trim_start());
            }
            from = to;
            if out.len() > ABOUT {
                break;
            }
        }
    }
    if let Some(end) = (out.len() > ABOUT).then(|| out[..ABOUT].rfind(' ')).flatten() {
        out.truncate(end + 1);
    }
    out
}

/// Whether what a guide says of a programme gives some game's sides.
pub(super) fn names_a_game(about: &str) -> bool {
    about.contains(" v ") || about.contains(" vs ")
}

/// The codes sport writes countries by.
const CODES: &[(&str, &str)] = &[
    ("afg", "afghanistan"), ("arg", "argentina"), ("aus", "australia"), ("ban", "bangladesh"), ("eng", "england"), ("fij", "fiji"),
    ("fra", "france"), ("ind", "india"), ("ire", "ireland"), ("ita", "italy"), ("jpn", "japan"), ("nam", "namibia"), ("ned", "netherlands"),
    ("nep", "nepal"), ("nz", "new zealand"), ("nzl", "new zealand"), ("pak", "pakistan"), ("rsa", "south africa"), ("sa", "south africa"),
    ("sco", "scotland"), ("sl", "sri lanka"), ("uae", "united arab emirates"), ("wal", "wales"), ("wi", "west indies"), ("zim", "zimbabwe"),
];

/// "RSA v ENG" with the countries' names. Beside a "v" only: elsewhere these are words of their own.
fn codes_out(text: String) -> String {
    if !names_a_game(&text) {
        return text;
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let versus = |w: Option<&&str>| w.is_some_and(|w| matches!(*w, "v" | "vs"));
    let named = words.iter().enumerate().map(|(i, w)| {
        // "SA W v IND W" too.
        let after = i + 1 + usize::from(matches!(words.get(i + 1), Some(&"w" | &"women")));
        let beside = versus(words.get(after)) || (i > 0 && versus(words.get(i - 1)));
        CODES.iter().find(|(code, _)| beside && code == w).map_or(*w, |(_, country)| country)
    });
    format!(" {} ", named.collect::<Vec<_>>().join(" "))
}

/// A guide title's words, with national teams' nicknames and codes as their countries: "BLACKCAPS v India", "RSA v ENG".
pub fn title_words(title: &str) -> String {
    let mut text = if title.contains("(W)") { names::words(&title.replace("(W)", " women ")) } else { names::words(title) };
    for (nick, country) in [
        (" black caps ", " new zealand "), (" blackcaps ", " new zealand "), (" white ferns ", " new zealand women "),
        (" proteas ", " south africa "), (" windies ", " west indies "), (" southern stars ", " australia women "),
    ] {
        if text.contains(nick) {
            text = text.replace(nick, country);
        }
    }
    codes_out(text)
}

// ---- A slot's name -----------------------------------------------------------------------------------------------

/// What an event slot's name says it is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    /// Nothing scheduled: "NO EVENT STREAMING", or just the slot's number.
    Idle,
    Upcoming,
    Live,
    Ended,
    Replay,
    /// Names an event without saying when.
    Named,
}

rx!(ended, r"(?i)^\s*(ENDED|END)\b");
rx!(placeholder, r"(?i)NO EVENT|\b209\d-\d\d-\d\d");
// Only a service tag and a number: ":MAX SE  15", "UFC 10:".
rx!(bare_slot, r"^[\s:(]*[A-Za-z0-9+&.'():| ]{0,34}?\s*\d{1,4}\s*(\([A-Z]\))?\s*:?\s*$");
rx!(replay_words, r"(?i)\b(replay|replays|rebroadcast|highlights|rewind|condensed|re-air|encore|best of|in 30|full match|recap|review)\b|\(R\)");
rx!(next_mark, r"(?i)^\s*(NEXT|UPCOMING|SOON)\b");
rx!(live_mark, r"(?i)^\s*LIVE\b");
rx!(matchup, r"(?i)\b(vs?\.?|at)\s+\S|\s@\s[A-Za-z]");

/// Whether a slot's title names two sides.
pub(super) fn two_sided(title: &str) -> bool {
    matchup().is_match(title)
}

pub fn slot_state(name: &str, category: &str) -> SlotState {
    if ended().is_match(name) {
        SlotState::Ended
    } else if !matchup().is_match(name) && (placeholder().is_match(name) || bare_slot().is_match(name.trim())) {
        SlotState::Idle
    } else if replay_words().is_match(name) || category.to_uppercase().contains("REPLAY") {
        SlotState::Replay
    } else if next_mark().is_match(name) {
        SlotState::Upcoming
    } else if live_mark().is_match(name) {
        SlotState::Live
    } else {
        SlotState::Named
    }
}

rx!(ymd, r"\b(20\d\d)-(\d\d)-(\d\d)\b");
rx!(dmy, r"\b(\d\d)-(\d\d)-(20\d\d)\b");
rx!(month_day, r"(?i)\b(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\.? (\d{1,2})\b");
rx!(day_month, r"(?i)\b(\d{1,2}) (Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\b");

/// The day (since 1970) a slot's name gives, if any. One without a year is in whichever year is nearest `about`.
pub(super) fn slot_day(name: &str, about: i64) -> Option<i64> {
    let n = |s: &str| s.parse::<i64>().unwrap_or(0);
    let month = |s: &str| {
        const MONTHS: &str = "janfebmaraprmayjunjulaugsepoctnovdec";
        MONTHS.find(&s[..3].to_lowercase()).map_or(1, |i| i as i64 / 3 + 1)
    };
    let nearest = |m: i64, d: i64| {
        let year = date(about).0;
        (year - 1..=year + 1).map(|y| days(y, m, d)).min_by_key(|day| (day - about).abs())
    };
    if let Some(c) = ymd().captures(name) {
        return Some(days(n(&c[1]), n(&c[2]), n(&c[3])));
    }
    if let Some(c) = dmy().captures(name) {
        return Some(days(n(&c[3]), n(&c[2]), n(&c[1])));
    }
    for c in month_day().captures_iter(name) {
        // "Nov 19:00" is a time, not the 19th.
        let after = name[c.get(0).unwrap().end()..].as_bytes();
        let time = matches!(after.first(), Some(b':' | b'.')) && after.get(1).is_some_and(u8::is_ascii_digit);
        if !time {
            return nearest(month(&c[1]), n(&c[2]));
        }
    }
    day_month().captures(name).and_then(|c| nearest(month(&c[2]), n(&c[1])))
}

/// A slot's event in its provider's words, without the status, date, slot number and package around it:
/// "NEXT | BOS - CELTICS VS ORL - MAGIC | Mon 16 Nov 18:00 EST (US) | 8K EXCLUSIVE | US: NBA PASS PPV 1".
pub(super) fn slot_title(name: &str) -> String {
    let part = name
        .split('|')
        .map(str::trim)
        .find(|p| !p.is_empty() && !around().is_match(p) && !(slot_day(p, 0).is_some() && dated().is_match(p)))
        .unwrap_or(name);
    let part = trailing().replace(part, "");
    let part = leading().replace(&part, "");
    let part = repeated().replace(&part, "");
    if part.trim().is_empty() { name.trim().to_string() } else { part.trim().to_string() }
}
rx!(around, r"(?i)^(NEXT|LIVE|UPCOMING|SOON|\d*K? ?EXCLUSIVE|[A-Z]{2,4}: .*\b(PPV|EVENT) ?\d*|(\(?[A-Z]{2,3}\)? ?)?\([^)]*\))$");
// Nothing but a date and time (and its zone).
rx!(dated, r"(?i)^(Mon|Tue|Wed|Thu|Fri|Sat|Sun)?[a-z]*,? ?(\d{1,2} [a-z]{3}|\d\d-\d\d-\d{4}|\d{4}-\d\d-\d\d)\b");
rx!(trailing, r"(?i)\s*(@ (Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]* \d.*|\(20\d\d-\d\d-\d\d[^)]*\)|:[A-Z0-9+& ]+\s\d{1,3})\s*$");
// A status, the service's tag and the season's year: "svclive: 2026 Alpha vs Beta".
rx!(leading, r"(?i)^\s*((NEXT|LIVE|UPCOMING|SOON)\s*[:-]\s*)?([a-z0-9&+]{1,10}\s*:\s+)?(20\d\d\s+)?");
// The same names again, shorter: "Alpha Owls vs Beta Foxes (Owls vs Foxes)".
rx!(repeated, r"\s*\([^()]*(\([^()]*\))?\)\s*$");

/// Whether a slot carries this event, and how many days its own date is off (0 when it has none; its time zone is
/// unknown, so one day is allowed). `text` is the name's [`names::words`]. `of_sport`: whether it names the sport, asked
/// only when that would settle it: "NBA: Oklahoma City vs Minnesota" gives the sides by their cities.
pub fn slot_names(slot: &str, text: &str, event: &SportEvent, wanted: &Wanted, now: i64, of_sport: impl Fn() -> bool) -> Option<i64> {
    if wanted.other_squad(text) {
        return None;
    }
    let named = wanted.named_in(text) || (wanted.in_title(text, true) && of_sport());
    if !named || ended().is_match(slot) {
        return None;
    }
    let day = event.start.div_euclid(DAY);
    // An American evening is the next day by UTC: "Fri 25 Dec 19:00 EST" is the right day for the 26th at 00:00.
    let evening = event.start.rem_euclid(DAY) < 9 * HOUR;
    match slot_day(slot, day).map(|d| if evening && d == day - 1 { 0 } else { (d - day).abs() }) {
        Some(off) => (off <= 1).then_some(off),
        // No date: only an event about now can be the one meant.
        None => (now - 6 * HOUR..=now + 30 * HOUR).contains(&event.start).then_some(0),
    }
}

// ---- Dates -------------------------------------------------------------------------------------------------------

/// Days since 1970 of a calendar date.
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The calendar date (year, month, day) of a day since 1970.
pub fn date(day: i64) -> (i64, i64, i64) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

rx!(iso, r"^(\d{4})-(\d\d)-(\d\d)T(\d\d):(\d\d)(?::(\d\d)(?:\.\d+)?)?(?:Z|([+-])(\d\d):?(\d\d))$");

/// A schedule's time as UTC ms: "2026-11-19T15:30Z", "2026-11-19T15:30:00+0100". One without a zone gives nothing.
pub fn utc(text: &str) -> Option<i64> {
    let c = iso().captures(text.trim())?;
    let n = |i: usize| c.get(i).map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(0));
    let offset = (n(8) * 60 + n(9)) * if &c.get(7).map_or("+", |m| m.as_str()) == &"-" { -1 } else { 1 };
    Some(days(n(1), n(2), n(3)) * DAY + (n(4) * 60 + n(5) - offset) * MINUTE + n(6) * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(at: &str) -> SportEvent {
        let side = |names: &[&str]| Side { names: variants(names.iter().copied()), ..Default::default() };
        SportEvent {
            title: "Alpha Owls at Beta Foxes".into(),
            sides: vec![side(&["Alpha Owls", "Owls"]), side(&["Beta Foxes", "Foxes"])],
            start: utc(at).unwrap(),
            ..Default::default()
        }
    }
    fn carries(slot: &str, e: &SportEvent, now: i64) -> bool {
        slot_names(slot, &names::words(slot), e, &Wanted::new(e), now, || false).is_some()
    }

    #[test]
    fn a_slot_must_name_both_sides_on_the_right_day() {
        let e = game("2026-11-18T01:00:00Z");
        let now = e.start - 6 * HOUR;
        assert!(carries("US (SVC 005) | Owls vs. Foxes (2026-11-17 20:00:10)", &e, now));
        assert!(carries("Owls vs Foxes @ Nov 17 8:00 PM :SVC  04", &e, now));
        assert!(carries("Owls vs Foxes", &e, now));
        assert!(!carries("Owls vs Foxes", &e, now - 5 * DAY));
        assert!(!carries("NEXT | OWLS VS FOXES | Mon 15 Nov 19:00 EST (US)", &e, now));
        assert!(!carries("US (SVC 006) | Owls vs. Bears (2026-11-17 20:00:10)", &e, now));
        assert!(!carries("End | Owls vs. Foxes | all | 17-11-2026 | 00:00 (GMT)", &e, now));
        // Another sport's game between the same cities.
        assert!(!carries("US (SVC+ 241) | Hockey: Alpha vs. Beta (2026-11-17 18:30:40)", &e, now));
    }

    #[test]
    fn the_womens_game_is_not_the_mens() {
        let side = |name: &str| Side { names: variants([name]), ..Default::default() };
        let of = |a: &str, b: &str| SportEvent { sport: "cricket".into(), sides: vec![side(a), side(b)], start: utc("2026-11-18T10:00:00Z").unwrap(), ..Default::default() };
        let (men, women, young) = (of("England", "India"), of("England Women", "India Women"), of("England U21", "India U21"));
        let on = |slot: &str, e: &SportEvent| carries(slot, e, men.start);
        for slot in ["England Women vs India Women", "CRICKET: India W vs England W (2nd T20)", "England Women's v India Women's"] {
            assert!(!on(slot, &men) && on(slot, &women), "{slot}");
        }
        for slot in ["England U21 vs India U21", "England Under 21 v India Under 21"] {
            assert!(!on(slot, &men) && !on(slot, &women), "{slot}");
        }
        assert!(on("England U21 vs India U21", &young));
        // One that doesn't say may be either; what does say comes first (`ways`).
        assert!(on("England vs India", &men) && on("England vs India", &women));
        assert!(Wanted::new(&women).same_squad(&names::words("England Women vs India Women")));
        assert!(!Wanted::new(&women).same_squad(&names::words("England vs India")));
        // Players have no such sides.
        let tennis = SportEvent { sport: "tennis".into(), ..of("Alpha", "Beta") };
        assert!(on("Women's Singles: Alpha vs Beta", &tennis));
    }

    #[test]
    fn countries_go_by_codes_and_clubs_by_their_towns() {
        assert_eq!(title_words("Int CRI (W) '26: RSA v IND 2nd T20"), " int cri women 26 south africa v india 2nd t20 ");
        assert_eq!(title_words("SA W v ENG W"), " south africa w v england w ");
        assert_eq!(title_words("Wi-Fi v Sl Ban"), " wi fi v sri lanka ban ");
        assert_eq!(title_words("IND: Eng News"), " ind eng news ");
        assert_eq!(about_words("Dr. No v St. Louis. Then more (live), at 7.15pm!"), " dr no v st louis | then more | live | at 7 15pm ");
        let side = |name: &str| Side { names: vec![name.into()], place: Some("Australia".into()), ..Default::default() };
        let of = |a: &str, b: &str| Wanted::new(&SportEvent { sport: "cricket".into(), sides: vec![side(a), side(b)], ..Default::default() });
        let hobart = of("Hobart Hurricanes", "Melbourne Stars");
        assert!(hobart.told(" bbl ", &about_words("Hobart v Melbourne Stars"), true) && !hobart.told(" news ", &about_words("Hobart v Melbourne Stars"), false));
        assert!(!of("Melbourne Renegades", "Melbourne Stars").in_title(&title_words("BBL: Melbourne v Perth"), true));
    }

    #[test]
    fn a_date_without_a_year_works_across_new_year() {
        let e = game("2027-01-01T01:00:00Z");
        assert!(carries("Owls vs Foxes @ Dec 31 8:00 PM", &e, e.start - HOUR));
        assert!(!carries("Owls vs Foxes @ Dec 28 8:00 PM", &e, e.start - HOUR));
    }

    #[test]
    fn slot_titles() {
        for (name, title) in [
            ("NEXT | ALP - OWLS VS BET - FOXES | Mon 16 Nov 18:00 EST (US) | 8K EXCLUSIVE | US: SVC PASS PPV 1", "ALP - OWLS VS BET - FOXES"),
            ("US (SVC 005) | Owls vs. Foxes (2026-11-17 20:00:10)", "Owls vs. Foxes"),
            ("(MX) (SVC 10) | Example Series _ Final (2026-11-20 20:55:00)", "Example Series _ Final"),
            ("Owls vs Foxes @ Nov 16 7:30 PM :Svc+  09", "Owls vs Foxes"),
            ("Next | Owls Vs Foxes || English | SVC | 16-11-2026 | 23:40 (GMT) | 8K EXCLUSIVE | XX: AR PPV 22", "Owls Vs Foxes"),
            ("svclive: 2026 Alpha Owls vs Beta Foxes - Cricket (Owls vs Foxes) (2026-11-29 05:00:00)", "Alpha Owls vs Beta Foxes - Cricket"),
            ("Example T10 League 2026 - 22nd Match", "Example T10 League 2026 - 22nd Match"),
        ] {
            assert_eq!(slot_title(name), title, "{name}");
        }
    }

    #[test]
    fn slot_states() {
        use SlotState::*;
        for (name, category, state) in [
            ("- NO EVENT STREAMING - | 8K EXCLUSIVE | US: SVC PPV 210", "US| SVC PPV", Idle),
            (":SVC SE  15", "SE| SVC PPV", Idle),
            ("US (SVC+ 556) |  (2098-12-31 08:01:04)", "US| SVC+ PPV", Idle),
            ("Svc Event 08 :", "XX| SVC PPV", Idle),
            ("(JM) SVC PLAY 89 (D)", "US| SVC PLAY PPV", Idle),
            ("svcwrestling: Example Holiday Classic (Mat 2) (2026-11-27 10:00:00)", "US| SVC PPV", Named),
            ("svccheer: 2026 REBROADCAST: Example Spectacular (2026-12-06 04:50:00)", "US| SVC PPV", Replay),
            ("ENDED | ALPHA VS. BETA | Sun 15 Nov 14:00 EST (US)", "US| SVC PPV", Ended),
            ("Svc Owls in 30: Foxes vs. Owls A @ Nov 16 12:30 :SVC+  32", "CA| SVC+ PPV", Replay),
            ("Alpha vs Beta", "US| SOCCER REPLAY", Replay),
            ("NEXT | PLACE: RACE | Sat 21 Nov 21:50 EST (US)", "US| SVC F1 PPV", Upcoming),
            ("LIVE | ALPHA VS. BETA | Mon 16 Nov 15:30 EST (US)", "US| SVC PPV", Live),
            ("US (SVC 005) | Owls vs. Foxes (2026-11-17 19:00:10)", "US| SVC PPV", Named),
        ] {
            assert_eq!(slot_state(name, category), state, "{name}");
        }
    }

    #[test]
    fn times() {
        assert_eq!(utc("1970-01-02T00:00Z"), Some(DAY));
        assert_eq!(utc("2026-11-19T15:30:00+0100"), utc("2026-11-19T14:30Z"));
        assert_eq!(utc("2026-11-19T15:30:00-05:00"), utc("2026-11-19T20:30:00.000Z"));
        assert_eq!(utc("2026-11-19"), None);
        for d in [-1, 0, 11_016, 20_776, 21_000] {
            let (y, m, dd) = date(d);
            assert_eq!(days(y, m, dd), d);
        }
        assert_eq!(date(utc("2028-02-29T10:00Z").unwrap() / DAY), (2028, 2, 29));
    }

    #[test]
    fn an_event_ends() {
        let mut e = game("2026-11-18T01:00:00Z");
        assert!(e.on(e.start - 5 * MINUTE) && !e.on(e.start - 20 * MINUTE));
        e.live = true;
        e.settle(e.start + 9 * HOUR);
        assert!(e.on(e.start + 9 * HOUR), "running over");
        e.live = false;
        e.settle(e.start + 6 * HOUR);
        assert!(e.finished);
    }

    #[test]
    fn a_game_last_heard_of_long_ago_isnt_still_on() {
        let mut e = SportEvent { live: true, close: true, stage: Some("3rd, 5:20".into()), days: 1, ..game("2026-11-18T01:00:00Z") };
        e.sides[0].score = Some("70".into());
        let after = |hours: i64| {
            let mut e = e.clone();
            e.doubt(e.start + hours * HOUR);
            e
        };
        let soon = after(1);
        assert!(soon.on(soon.start + HOUR) && soon.sides[0].score.is_some());
        let later = after(35);
        assert!(later.finished && !later.live && !later.on(later.start + 35 * HOUR));
        assert_eq!((later.stage.as_deref(), later.sides[0].score.as_deref()), (None, None), "that was no final score");
        // One known to be over keeps how it ended.
        let mut over = SportEvent { live: false, finished: true, stage: Some("Final".into()), ..e.clone() };
        over.doubt(e.start + 35 * HOUR);
        assert_eq!((over.stage.as_deref(), over.sides[0].score.as_deref()), (Some("Final"), Some("70")));
        // A Test goes on the next day, and is over after its last.
        let test = SportEvent { days: 5, first_day: Some(e.start), end: Some(e.start + 9 * HOUR), ..e.clone() };
        let at = |hours: i64| {
            let (mut t, now) = (test.clone(), e.start + hours * HOUR);
            t.doubt(now);
            t.settle(now);
            ((t.start - e.start) / DAY, t.on(now), t.finished)
        };
        assert_eq!([at(2), at(8), at(12), at(25), at(24 * 4 + 1), at(24 * 4 + 10)], [(0, true, false), (0, true, false), (1, false, false), (1, true, false), (4, true, false), (4, false, true)]);
    }
}
