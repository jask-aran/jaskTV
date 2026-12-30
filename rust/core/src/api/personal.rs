//! Discovery's rows for whoever is watching, beside TMDB's: "Because you watched X", what is short enough for tonight, and
//! collections made of what this profile watches (the rest of a series, a director or an actor, anime, a kind of film).
//!
//! Everything is worked out here, from this profile's own positions and watchlist. TMDB is asked only what the pages ask it
//! anyway (a title, a person, a series), the playlists' provider and the add-ons never.
//!
//! A page never waits for it: `Api::home` shows the rows that were made last (kept beside the saved pages, for each profile)
//! and asks for others when it's another day or something else was watched. They are made on a thread of their own, over a
//! connection to the catalogue that is closed again after.
use super::catalogue::Weighed;
use super::*;
use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};

/// The rows' ids all begin with this: warm.rs and `lent` know them by it.
const OURS: &str = "for-you-";

/// Whether a shelf is one of these.
pub(super) fn is(shelf: &Value) -> bool { shelf["id"].as_str().is_some_and(|id| id.starts_with(OURS)) }

/// How many titles a row shows, and how many are kept for it: some of them will be in TMDB's rows.
const SHOWN: usize = 18;
const SPARE: usize = 30;
/// The fewest a row is shown with: one to browse, a person's, and the rest of a series, which is as long as it is.
const FULL: usize = 8;
const PERSON: usize = 6;
const SERIES: usize = 4;
/// What counts as short, in minutes. Under an hour it's an episode or a short, not a film for the evening.
const SHORT: std::ops::RangeInclusive<i64> = 60..=100;
const DAY: i64 = 86_400_000;

// ---- genres ---------------------------------------------------------------------------------------------------------

/// TMDB's genres, by the names they come under, and how one is spoken of: of films and of shows. A title's are bits in this
/// order, which `Known` keeps on disk: add new ones at the end.
const GENRES: [(&[&str], &str, &str); 21] = [
    (&["action", "action & adventure"], "action movies", "action shows"), (&["adventure"], "adventure movies", "adventure shows"),
    (&["animation"], "animated movies", "animated shows"), (&["comedy"], "comedies", "comedies"), (&["crime"], "crime movies", "crime shows"),
    (&["documentary"], "documentaries", "documentaries"), (&["drama"], "dramas", "dramas"), (&["family"], "family movies", "family shows"),
    (&["fantasy"], "fantasy movies", "fantasy shows"), (&["history"], "historical movies", "historical shows"), (&["horror"], "horror movies", "horror shows"),
    (&["music"], "movies about music", "shows about music"), (&["mystery"], "mysteries", "mysteries"), (&["romance"], "romances", "romances"),
    (&["science fiction", "sci-fi", "sci-fi & fantasy"], "science fiction", "science fiction and fantasy"), (&["thriller"], "thrillers", "thrillers"),
    (&["war", "war & politics"], "war movies", "shows about war and politics"), (&["western"], "westerns", "westerns"),
    (&["reality"], "reality movies", "reality shows"), (&["kids"], "kids’ movies", "kids’ shows"), (&["soap"], "soaps", "soaps"),
];
const ANIMATION: u32 = 1 << 2;

fn bits<'a>(genres: impl Iterator<Item = &'a str>) -> u32 {
    genres.fold(0, |all, g| { let g = g.trim().to_lowercase(); GENRES.iter().position(|(names, ..)| names.contains(&g.as_str())).map_or(all, |n| all | 1 << n) })
}

fn names_of(v: &Value) -> u32 { bits(v.as_array().into_iter().flatten().filter_map(|g| g.as_str().or(g["name"].as_str()))) }

/// A film's name without what says which of its series it is: "john wick: chapter 2" and "john wick 3" are "john wick".
pub(super) fn series_of(lower: &str) -> &str {
    let mut name = lower.split(": ").next().unwrap_or(lower).trim();
    if let Some((first, last)) = name.rsplit_once(' ') {
        let n = last.trim_start_matches('#');
        if !n.is_empty() && n.len() < 3 && n.bytes().all(|b| b.is_ascii_digit()) || matches!(last, "ii" | "iii" | "iv" | "v" | "vi" | "vii" | "viii" | "ix") {
            name = first.trim_end_matches(" part").trim_end_matches(" chapter").trim();
        }
    }
    name
}

// ---- what TMDB says of a title ----------------------------------------------------------------------------------------

/// The part of a title's page this needs.
#[derive(Default, Clone)]
pub(super) struct About {
    similar: Vec<Value>,
    /// Id, name, and whether they made it (else they're in it).
    people: Vec<(i64, String, bool)>,
    series: Option<(i64, String)>,
    genres: u32,
}

impl About {
    fn of(mut v: Value, show: bool) -> About {
        let person = |p: &Value, made: bool| Some((p["id"].as_i64()?, p["name"].as_str()?.to_string(), made));
        let mut people: Vec<_> = if show { v["created_by"].as_array().into_iter().flatten().filter_map(|p| person(p, true)).collect() }
            else { v["credits"]["crew"].as_array().into_iter().flatten().filter(|c| c["job"] == "Director").filter_map(|p| person(p, true)).collect() };
        // Those named first carry it.
        people.extend(v[if show { "aggregate_credits" } else { "credits" }]["cast"].as_array().into_iter().flatten().take(4).filter_map(|p| person(p, false)));
        let series = &v["belongs_to_collection"];
        let series = series["id"].as_i64().zip(series["name"].as_str().map(String::from));
        let genres = names_of(&v["genres"]);
        let similar = match v["recommendations"]["results"].take() { Value::Array(a) => a, _ => vec![] };
        About { similar, people, series, genres }
    }
}

/// How the rows ask for what isn't in the catalogue. Every answer can be none.
pub(super) struct Ask<'a> {
    /// What TMDB says of a title: only what is kept here already, unless it may be asked.
    pub about: &'a dyn Fn(i64, bool) -> Option<About>,
    /// The titles of a film series, and those a person made or is in, as TMDB lists them.
    pub series: &'a dyn Fn(i64) -> Vec<Value>,
    pub person: &'a dyn Fn(i64, bool) -> Vec<Value>,
    /// How long films are, of those where it's known.
    pub minutes: &'a dyn Fn(&[i64]) -> HashMap<i64, i64>,
    /// Genres of titles whose own row has none.
    pub genres: &'a HashMap<i64, u32>,
    /// AniList's scores, by a card's key, out of 100.
    pub anime: &'a dyn Fn() -> HashMap<String, f64>,
}

// ---- what was watched -------------------------------------------------------------------------------------------------

/// A title: by TMDB's id, or a file of yours nobody identified, by its card's key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Who { Tmdb(i64), Own(String) }

/// One that was watched and not given up on.
#[derive(Clone, Debug)]
struct Liked { who: Who, title: String, year: i64, genres: u32, language: Option<String>, weight: f64 }

#[derive(Default)]
struct Play { done: f64, by_hand: bool, t: i64, episodes: usize }

/// What a position's key is of, among the films or among the shows.
fn who_of(ix: &Index, own: &OwnedIndex, mine: &[Owned], shows: bool, key: &str, series: &mut HashMap<String, Option<Who>>) -> Option<Who> {
    if let Some(id) = key.strip_prefix("own:") {
        let o = &mine[own.file(id)?.0];
        return (o.show == shows).then(|| of_own(o));
    }
    if let Some(k) = addons::Key::parse(key) { return (k.show == shows).then_some(Who::Tmdb(k.tmdb)); }
    let mut parts = key.splitn(3, '|');
    let (kind, uid, id) = (parts.next()?, parts.next()?, parts.next()?);
    if (kind == "ep") != shows || !matches!(kind, "ep" | "movie") { return None; }
    let login = ix.logins.iter().position(|l| l.uid == uid)?;
    if !shows { return ix.film_of(login, id).map(Who::Tmdb); }
    let one = id.split_once('/')?.0;
    series.entry(format!("{uid}|{one}")).or_insert_with(|| ix.show_of(login, one).and_then(|s| s.0).map(Who::Tmdb)).clone()
}

fn of_own(o: &Owned) -> Who { o.tmdb.map_or_else(|| Who::Own(o.card["key"].as_str().unwrap_or("").into()), Who::Tmdb) }

/// Everything begun, which is never put forward, and the best of what was liked, the likeliest first.
fn watched(ix: &Index, mine: &[Owned], shows: bool, positions: &serde_json::Map<String, Value>, listed: &HashSet<i64>, now: i64) -> (HashSet<Who>, Vec<Liked>) {
    /// Of years of watching, the last of it says enough.
    const MOST: usize = 40;
    let own = OwnedIndex::new(mine);
    let mut series = HashMap::new();
    let mut plays: HashMap<Who, Play> = HashMap::new();
    for (key, p) in positions.iter().filter(|(_, p)| meaningful(p)) {
        let Some(who) = who_of(ix, &own, mine, shows, key, &mut series) else { continue };
        let (at, long) = (p["p"].as_f64().unwrap_or(0.0), p["d"].as_f64().unwrap_or(0.0));
        let play = plays.entry(who).or_default();
        play.done = play.done.max(if long > 0.0 { at / long } else { 0.0 });
        // A mark of a copy that was never opened has no length (marks.rs): when it was really watched isn't known.
        play.by_hand |= long == 1.0;
        play.t = play.t.max(p["t"].as_i64().unwrap_or(0));
        play.episodes += usize::from(finished(p));
    }
    let mut liked: Vec<(f64, &Who)> = plays.iter().filter_map(|(who, p)| {
        // A show's first episode is only a try.
        if if shows { p.episodes < 2 } else { p.done < 0.8 } { return None; }
        let days = (now - p.t).max(0) as f64 / DAY as f64;
        let mut weight = 0.5f64.powf(days / 30.0);
        if shows { weight *= 1.0 + p.episodes.min(10) as f64 / 10.0; } else if p.done < 0.95 { weight *= 0.8; }
        if p.by_hand { weight *= 0.4; }
        if matches!(who, Who::Tmdb(id) if listed.contains(id)) { weight *= 1.5; }
        Some((weight, who))
    }).collect();
    liked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| format!("{:?}", a.1).cmp(&format!("{:?}", b.1))));
    let liked = liked.into_iter().filter_map(|(weight, who)| {
        if let Who::Tmdb(id) = who {
            if let Some(i) = ix.info(shows, *id) {
                if i.nsfw || ix.for_adults(shows, *id) { return None; }
                return Some(Liked { who: who.clone(), title: i.title, year: i.year.unwrap_or(0), genres: bits(i.genres.iter().map(String::as_str)), language: i.original_language, weight });
            }
        }
        let card = &mine.iter().find(|o| o.show == shows && of_own(o) == *who)?.card;
        (card["nsfw"] != true).then(|| Liked { who: who.clone(), title: card["title"].as_str().unwrap_or("").into(), year: card["year"].as_i64().unwrap_or(0), genres: names_of(&card["genres"]),
            language: card["originalLanguage"].as_str().map(String::from), weight })
    }).filter(|l| !l.title.is_empty()).take(MOST).collect();
    (plays.into_keys().collect(), liked)
}

// ---- the rows ---------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Item {
    key: String,
    /// Its card, where only an add-on has it: neither the catalogue nor your files can make one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    card: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Row { id: String, title: String, least: usize, items: Vec<Item> }

/// One title that can be played here, as they are weighed.
#[derive(Clone, Copy)]
struct Candidate { w: Weighed, genres: u32, own: Option<u32> }

impl Candidate {
    /// How good it is likely to be. TMDB's votes aren't known, and a nine from three people is common: what many playlists'
    /// lists have several copies of is what many people watch.
    fn liked(&self) -> f32 {
        let w = &self.w;
        w.rating.min(8.5) + 0.45 * (1.0 + f32::from(w.many)).log2() - if w.rating > 8.7 && w.many < 3 { 1.5 } else { 0.0 }
    }
}

pub(super) struct World<'a> {
    pub ix: &'a Index,
    pub mine: &'a [Owned],
    pub shows: bool,
    /// With add-ons anything TMDB names can be played.
    pub anything: bool,
    pub ask: Ask<'a>,
    /// Which day it is, and whose rows these are: what changes daily goes by both.
    pub day: i64,
    pub whose: u64,
    begun: HashSet<Who>,
    liked: Vec<Liked>,
    own_of: HashMap<i64, usize>,
}

impl<'a> World<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(ix: &'a Index, mine: &'a [Owned], shows: bool, anything: bool, ask: Ask<'a>, positions: &serde_json::Map<String, Value>, listed: &HashSet<i64>, now: i64, whose: u64) -> World<'a> {
        let (begun, liked) = watched(ix, mine, shows, positions, listed, now);
        let own_of = mine.iter().enumerate().rev().filter(|(_, o)| o.show == shows).filter_map(|(n, o)| Some((o.tmdb?, n))).collect();
        World { ix, mine, shows, anything, ask, day: now / DAY, whose, begun, liked, own_of }
    }

    /// The same order all day, and another tomorrow.
    fn turn(&self, of: impl Hash) -> u64 {
        let mut h = DefaultHasher::new();
        (self.day, self.whose, of).hash(&mut h);
        h.finish()
    }

    fn item(&self, id: i64, listed: Option<&Value>) -> Option<Item> {
        if self.begun.contains(&Who::Tmdb(id)) { return None; }
        if let Some((i, _)) = self.ix.listed(self.shows, id) {
            return (i.poster.is_some() && !i.nsfw && !self.ix.for_adults(self.shows, id)).then(|| Item { key: format!("{}:{id}", if self.shows { "show" } else { "movie" }), card: None });
        }
        if let Some(n) = self.own_of.get(&id) { return self.own(*n); }
        let card = listed.filter(|_| self.anything).and_then(|v| listed_card(v, self.shows)).filter(|c| c["nsfw"] != true)?;
        Some(Item { key: card["key"].as_str()?.into(), card: Some(card) })
    }

    fn own(&self, n: usize) -> Option<Item> {
        let o = &self.mine[n];
        (!self.begun.contains(&of_own(o)) && o.card["nsfw"] != true && o.card["poster"].is_string()).then(|| Item { key: o.card["key"].as_str().unwrap_or("").into(), card: None })
    }

    fn candidate(&self, c: &Candidate) -> Option<Item> { match c.own { Some(n) => self.own(n as usize), None => self.item(c.w.id, None) } }

    /// Whether it's in a language they watch, once there is enough to tell by. Most of a large playlist is in others.
    fn understood(&self, c: &Candidate) -> bool {
        if self.liked.len() < 3 { return true; }
        let language = match c.own { Some(n) => self.mine[n as usize].card["originalLanguage"].as_str().map(String::from), None => self.ix.info(self.shows, c.w.id).and_then(|i| i.original_language) };
        language.is_none_or(|l| l == "en" || self.liked.iter().any(|w| w.language.as_deref() == Some(&*l)))
    }

    /// Everything that can be played here and is liked well enough to be put forward, the best first.
    fn pool(&self) -> Vec<Candidate> {
        const LEAST: f64 = 6.3;
        let mut all = Vec::new();
        self.ix.weighed(self.shows, LEAST, |w, tags| {
            let genres = tags.map_or(0, |t| bits(t.split(',')));
            all.push(Candidate { w, genres: if genres == 0 { self.ask.genres.get(&w.id).copied().unwrap_or(0) } else { genres }, own: None });
        });
        for (n, o) in self.mine.iter().enumerate().filter(|(_, o)| o.show == self.shows) {
            if o.tmdb.is_some_and(|id| self.ix.listed(self.shows, id).is_some()) { continue; }
            let Some(rating) = o.card["rating"].as_f64().filter(|r| *r >= LEAST) else { continue };
            // Someone went and got it: as good as several playlists having it.
            all.push(Candidate { w: Weighed { id: o.tmdb.unwrap_or(0), year: o.card["year"].as_i64().unwrap_or(0) as i16, rating: rating as f32, many: 8 }, genres: names_of(&o.card["genres"]), own: Some(n as u32) });
        }
        all.sort_unstable_by(|a, b| b.liked().total_cmp(&a.liked()).then(a.w.id.cmp(&b.w.id)));
        all
    }

    /// The rows in the order the page has them (see `woven`). `used`: a title is in one of them only.
    pub fn rows(&self) -> Vec<Row> {
        let pool = self.pool();
        let mut used: HashSet<String> = HashSet::new();
        let mut row = |id: String, title: String, least: usize, most: usize, items: &mut dyn Iterator<Item = Item>| -> Option<Row> {
            let mut took = HashSet::new();
            let items: Vec<Item> = items.filter(|i| !used.contains(&i.key) && took.insert(i.key.clone())).take(most).collect();
            if items.len() < least { return None; }
            used.extend(took);
            Some(Row { id: format!("{OURS}{id}"), title, least, items })
        };
        // Whole or not at all, so it's first to take its films.
        let series = self.series().and_then(|(title, items)| row("series".into(), title, SERIES, SPARE, &mut items.into_iter()));

        let mut because = Vec::new();
        let seeds = &self.liked[..self.liked.len().min(6)];
        // Two a day, further down the list each day.
        let first = if seeds.is_empty() { 0 } else { (self.day.unsigned_abs().wrapping_mul(2).wrapping_add(self.whose) % seeds.len() as u64) as usize };
        for seed in seeds.iter().cycle().skip(first).take(seeds.len()) {
            if because.len() == 2 { break; }
            let id = match &seed.who { Who::Tmdb(id) => id.to_string(), Who::Own(key) => key.clone() };
            because.extend(row(format!("because-{id}"), format!("Because you watched {}", seed.title), FULL, SPARE, &mut self.like(seed, &pool)));
        }

        let mut more: Vec<Row> = series.into_iter().collect();
        let kinds: [u8; 3] = [0, 1, 2];
        for kind in kinds.iter().cycle().skip((self.turn("kind") % 3) as usize).take(3) {
            if more.len() == 2 { break; }
            let found = match kind { 0 => self.person(), 1 => self.anime(&pool), _ => self.taste(&pool) };
            more.extend(found.and_then(|(id, title, least, items)| row(id, title, least, SPARE, &mut items.into_iter())));
        }
        let short = self.short(&pool).and_then(|items| row("short".into(), "Short enough for tonight".into(), FULL, SPARE, &mut items.into_iter()));

        let (mut because, mut more) = (because.into_iter(), more.into_iter());
        [because.next(), more.next(), because.next(), short, more.next()].into_iter().flatten().collect()
    }

    /// Titles like one they liked: those TMDB says go with it, then the catalogue's own of the same kind.
    fn like<'b>(&'b self, seed: &'b Liked, pool: &'b [Candidate]) -> Box<dyn Iterator<Item = Item> + 'b> {
        let about = match seed.who { Who::Tmdb(id) if id < MADE_UP => (self.ask.about)(id, true), _ => None }.unwrap_or_default();
        let named = about.similar.into_iter().filter_map(|v| self.item(v["id"].as_i64()?, Some(&v)));
        let genres = if seed.genres == 0 { about.genres } else { seed.genres };
        // Worked out only when TMDB's own don't fill the row.
        let rest = std::iter::once(()).flat_map(move |()| {
            let mut near: Vec<(f32, &Candidate)> = pool.iter().filter_map(|c| {
                let (both, any) = ((c.genres & genres).count_ones(), (c.genres | genres).count_ones());
                // One kind in common is no likeness between titles of several.
                if both == 0 || both * 2 < any { return None; }
                let years = if seed.year > 0 && c.w.year > 0 { (1.0 - (seed.year - i64::from(c.w.year)).abs() as f32 / 20.0).max(0.0) } else { 0.0 };
                Some((3.0 * both as f32 / any as f32 + years + 0.6 * c.liked(), c))
            }).collect();
            near.sort_by(|a, b| b.0.total_cmp(&a.0));
            near.truncate(200);
            near.into_iter().filter(|(_, c)| self.understood(c)).filter_map(|(_, c)| self.candidate(c)).collect::<Vec<_>>()
        });
        // A row of ten that TMDB vouches for is better than one with guesses behind them.
        let named: Vec<Item> = named.collect();
        let enough = named.len() >= 12;
        Box::new(named.into_iter().chain(rest.take(if enough { 0 } else { SHOWN })))
    }

    /// What is left of the film series they are in, the one they watched last first.
    fn series(&self) -> Option<(String, Vec<Item>)> {
        if self.shows { return None; }
        let (mut seen, mut left) = (HashSet::new(), Vec::<(String, Vec<Item>)>::new());
        for (n, l) in self.liked.iter().enumerate() {
            if left.len() == 4 { break; }
            // Asked about the few latest only; of the rest, what is here.
            let about = match l.who { Who::Tmdb(id) if id < MADE_UP => (self.ask.about)(id, n < 6), _ => None };
            let known = about.is_some();
            let (name, items) = match about.and_then(|a| a.series) {
                Some((id, name)) => {
                    if !seen.insert(id.to_string()) { continue; }
                    let mut parts = (self.ask.series)(id);
                    parts.sort_by_key(|p| p["release_date"].as_str().filter(|d| !d.is_empty()).unwrap_or("9999").to_string());
                    (name, parts.iter().filter_map(|p| self.item(p["id"].as_i64()?, Some(p))).collect::<Vec<_>>())
                }
                // TMDB says it's in none.
                None if known => continue,
                None => {
                    let lower = l.title.to_lowercase();
                    let base = series_of(&lower);
                    // A short word begins too many others.
                    if base.len() < 8 || !seen.insert(base.to_string()) { continue; }
                    (l.title.chars().take(base.chars().count()).collect(), self.named(base))
                }
            };
            if !items.is_empty() { left.push((name, items)); }
        }
        let name = left.first()?.0.trim_end_matches(" Collection").trim_end_matches(" Series").to_string();
        let title = if left.len() == 1 { format!("The rest of {name}") } else { "More from series you’ve started".into() };
        Some((title, left.into_iter().flat_map(|l| l.1).collect()))
    }

    /// The films of a series by their names alone, for when TMDB can't say. Several films that all have just that name are
    /// other films, not parts of one, whether or not they were watched.
    fn named(&self, base: &str) -> Vec<Item> {
        let mut parts: Vec<(i64, bool, Option<Item>)> = self.ix.series_named(false, base).into_iter().map(|(id, year, bare)| (year.unwrap_or(9999), bare, self.item(id, None))).collect();
        let own = self.mine.iter().enumerate().filter(|(_, o)| !o.show && series_of(&o.title_lower) == base && o.tmdb.is_none_or(|id| self.ix.listed(false, id).is_none()));
        parts.extend(own.map(|(n, o)| (o.card["year"].as_i64().unwrap_or(9999), o.title_lower == base, self.own(n))));
        if parts.iter().filter(|p| p.1).count() > 1 { parts.retain(|p| !p.1); }
        parts.sort_by_key(|p| p.0);
        parts.into_iter().filter_map(|p| p.2).collect()
    }

    /// Someone whose titles they come back to: two of a director's or three of an actor's, a series counting once.
    fn person(&self) -> Option<(String, String, usize, Vec<Item>)> {
        struct Met { id: i64, name: String, made: bool, weight: f64, of: HashSet<i64> }
        let mut met: Vec<Met> = Vec::new();
        for l in &self.liked {
            let Who::Tmdb(id) = l.who else { continue };
            let Some(about) = (self.ask.about)(id, false).filter(|_| id < MADE_UP) else { continue };
            let one = about.series.as_ref().map_or(id, |s| -s.0);
            for (who, name, made) in about.people {
                let at = met.iter().position(|m| m.id == who && m.made == made).unwrap_or_else(|| { met.push(Met { id: who, name, made, weight: 0.0, of: HashSet::new() }); met.len() - 1 });
                if met[at].of.insert(one) { met[at].weight += l.weight; }
            }
        }
        met.retain(|m| m.of.len() >= if m.made { 2 } else { 3 });
        met.sort_by(|a, b| (b.of.len(), b.weight).partial_cmp(&(a.of.len(), a.weight)).unwrap_or(std::cmp::Ordering::Equal).then(a.id.cmp(&b.id)));
        met.truncate(4);
        met.sort_by_key(|m| self.turn(m.id));
        met.into_iter().take(3).find_map(|m| {
            let mut titles = (self.ask.person)(m.id, m.made);
            // Few votes are few viewers, or something not out yet.
            titles.retain(|t| t["vote_average"].as_f64().unwrap_or(0.0) >= 6.0 && t["vote_count"].as_i64().unwrap_or(0) >= 100);
            titles.sort_by_key(|t| -t["vote_count"].as_i64().unwrap_or(0));
            let items: Vec<Item> = titles.iter().filter_map(|t| self.item(t["id"].as_i64()?, Some(t))).collect();
            let title = match (m.made, self.shows) { (false, _) => format!("Because you watch {}", m.name), (true, false) => format!("Because you watch {}’s movies", m.name), (true, true) => format!("Because you watch {}’s shows", m.name) };
            (items.len() >= PERSON).then(|| (format!("person-{}", m.id), title, PERSON, items))
        })
    }

    /// Anime, best first by AniList's score where it's known: the score its card shows.
    fn anime(&self, pool: &[Candidate]) -> Option<(String, String, usize, Vec<Item>)> {
        let is = |genres: u32, language: Option<&str>| genres & ANIMATION != 0 && language == Some("ja");
        if self.liked.iter().filter(|l| is(l.genres, l.language.as_deref())).count() < 2 { return None; }
        let scores = (self.ask.anime)();
        let mut found: Vec<(f64, Item)> = pool.iter().filter(|c| c.genres & ANIMATION != 0).take(600).filter_map(|c| {
            let language = match c.own { Some(n) => self.mine[n as usize].card["originalLanguage"].as_str().map(String::from), None => self.ix.info(self.shows, c.w.id)?.original_language };
            if !is(c.genres, language.as_deref()) { return None; }
            let score = scores.get(&format!("{}:{}", if self.shows { "show" } else { "movie" }, c.w.id)).map_or(f64::from(c.liked()), |s| s / 10.0 + 1.0);
            Some((score, self.candidate(c)?))
        }).take(60).collect();
        self.of_today(&mut found);
        Some(("anime".into(), "Because you watch anime".into(), FULL, found.into_iter().map(|f| f.1).collect()))
    }

    /// A kind of film they watch far more of than there is, of one time if it is: "1990s thrillers".
    fn taste(&self, pool: &[Candidate]) -> Option<(String, String, usize, Vec<Item>)> {
        // What they are isn't in the row of every title.
        let of: Vec<(u32, i64)> = self.liked.iter().filter_map(|l| {
            let genres = if l.genres > 0 { l.genres } else { match l.who { Who::Tmdb(id) => self.ask.genres.get(&id).copied().or_else(|| (self.ask.about)(id, false).map(|a| a.genres))?, _ => 0 } };
            (genres > 0).then_some((genres, l.year / 10 * 10))
        }).collect();
        if of.len() < 6 { return None; }
        let known = pool.iter().filter(|c| c.genres > 0).count().max(1) as f64;
        // How much more of these they watch than comes by chance.
        let more = |count: usize, there: usize| (count as f64 / of.len() as f64) / (there as f64 / known).max(0.001);
        let mut best: Option<(f64, usize, i64)> = None;
        for g in 0..GENRES.len() {
            let has = |genres: u32| genres & 1 << g != 0;
            let count = of.iter().filter(|(b, _)| has(*b)).count();
            if count >= 5 && count * 5 >= of.len() * 2 {
                let much = more(count, pool.iter().filter(|c| has(c.genres)).count());
                if much >= 1.5 && best.is_none_or(|b| much > b.0) { best = Some((much, g, 0)); }
            }
            for decade in of.iter().map(|o| o.1).collect::<BTreeSet<_>>() {
                let count = of.iter().filter(|(b, d)| has(*b) && *d == decade).count();
                // This decade's is only what is new. An older one is a taste.
                if count < 4 || count * 4 < of.len() || !(1900..2010).contains(&decade) { continue; }
                let much = more(count, pool.iter().filter(|c| has(c.genres) && i64::from(c.w.year) / 10 * 10 == decade).count());
                if much >= 2.0 && best.is_none_or(|b| much > b.0) { best = Some((much, g, decade)); }
            }
        }
        let (_, g, decade) = best?;
        let mut found: Vec<(f64, Item)> = pool.iter().filter(|c| c.genres & 1 << g != 0 && (decade == 0 || i64::from(c.w.year) / 10 * 10 == decade)).take(400)
            .filter(|c| self.understood(c)).filter_map(|c| Some((f64::from(c.liked()), self.candidate(c)?))).take(60).collect();
        self.of_today(&mut found);
        let kind = if self.shows { GENRES[g].2 } else { GENRES[g].1 };
        let title = if decade == 0 { format!("Because you watch {kind}") } else { format!("Because you watch {decade}s {kind}") };
        Some(("taste".into(), title, FULL, found.into_iter().map(|f| f.1).collect()))
    }

    /// Films they can start late. Not for shows: nothing here says how long the episodes are of a show that was never opened,
    /// and TMDB has stopped saying it.
    fn short(&self, pool: &[Candidate]) -> Option<Vec<Item>> {
        if self.shows { return None; }
        let good: Vec<&Candidate> = pool.iter().filter(|c| c.w.rating >= 7.0 && c.w.id > 0 && c.w.id < MADE_UP).take(1500).collect();
        let minutes = (self.ask.minutes)(&good.iter().map(|c| c.w.id).collect::<Vec<_>>());
        let mut found: Vec<(f64, Item)> = good.into_iter().filter(|c| minutes.get(&c.w.id).is_some_and(|m| SHORT.contains(m)))
            .filter(|c| self.understood(c)).filter_map(|c| Some((f64::from(c.liked()), self.candidate(c)?))).take(90).collect();
        self.of_today(&mut found);
        Some(found.into_iter().map(|f| f.1).collect())
    }

    /// A row's worth of these, others each day, with the best of them first.
    fn of_today(&self, found: &mut Vec<(f64, Item)>) {
        found.sort_by_key(|f| self.turn(&f.1.key));
        found.truncate(SPARE);
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
    }
}

/// Theirs among TMDB's. What they watched says more than what everyone does, so such a row leads, right under the banner,
/// which is trending already; then one of each in turn, so that neither kind is a long way down. Without anything watched
/// there is no such row, and TMDB's lead.
fn woven(others: Vec<Value>, ours: Vec<Value>) -> Vec<Value> {
    let lead = ours.first().is_some_and(|r| r["id"].as_str().is_some_and(|id| id.starts_with("for-you-because-")));
    let (mut others, mut ours) = (others.into_iter(), ours.into_iter());
    let mut out = Vec::new();
    if lead { out.extend(ours.next()); }
    loop {
        let (a, b) = (others.next(), ours.next());
        if a.is_none() && b.is_none() { return out; }
        out.extend(a);
        out.extend(b);
    }
}

// ---- kept and made ----------------------------------------------------------------------------------------------------

/// The rows of one profile, and what they were made from.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    day: i64,
    /// What was begun and what was finished.
    seen: u64,
    /// When the last of it was.
    until: i64,
    /// The catalogue, your files and what there is to play from.
    of: u64,
    made: i64,
    rows: Vec<Row>,
}

/// What is known of films whose own row in the catalogue doesn't say: minutes and genres. The same for everyone.
type Facts = HashMap<i64, (i64, u32)>;
const FACTS: &str = "for-you-facts";
/// How many of those are kept, how many are asked for at a time, and at the very first.
const MOST_FACTS: usize = 1200;
const LEARN: usize = 20;
const LEARN_FIRST: usize = 60;

#[derive(Default)]
pub(super) struct Personal {
    /// By the name they're kept under: what the pages ask for, each time.
    kept: Mutex<HashMap<String, Arc<Kept>>>,
    /// Those to be made, and since when. Whoever makes them goes on until there are none.
    wanted: Mutex<HashMap<(String, bool), Instant>>,
    making: AtomicBool,
}

fn name_of(shows: bool, profile: &str) -> String { profiles::view_of(format!("for-you-{}", if shows { "shows" } else { "movies" }), profile) }

fn hash_of(of: impl Hash) -> u64 { let mut h = DefaultHasher::new(); of.hash(&mut h); h.finish() }

/// What was begun and finished, and when the last of it was.
fn seen(positions: &serde_json::Map<String, Value>) -> (u64, i64) {
    let mut all: Vec<(&String, bool)> = Vec::new();
    let mut until = 0;
    for (k, p) in positions.iter().filter(|(_, p)| meaningful(p)) { all.push((k, finished(p))); until = until.max(p["t"].as_i64().unwrap_or(0)); }
    all.sort_unstable();
    (hash_of(all), until)
}

impl Api {
    /// `others` with this profile's rows among them, and whether better ones are being made: then the app asks again.
    pub(super) fn with_personal(&self, core: &Core, ix: &Index, shows: bool, featured: &[Value], others: Vec<Value>, card: &dyn Fn(i64) -> Option<Value>) -> (Vec<Value>, bool) {
        let profile = core.link.profile();
        let mine = owned_snapshot(core);
        let anything = self.addons.has(core);
        // Nothing of one's own to play from: Discovery is TMDB's alone, or what is free.
        if ix.count(shows) == 0 && !anything && !mine.iter().any(|o| o.show == shows) { return (others, false); }
        let positions = self.positions(core);
        let (seen, _) = seen(&positions);
        let of = hash_of((ix.fingerprint, mine.len(), mine.first().and_then(|o| o.card["added"].as_i64()), anything, core.tmdb_key().is_empty()));
        let name = name_of(shows, &profile);
        let kept = self.personal_kept(&name);
        let now = now_ms();
        let today = kept.as_ref().is_some_and(|k| k.day == now / DAY);
        // While films are being matched the catalogue changes every few minutes.
        let current = today && kept.as_ref().is_some_and(|k| k.seen == seen && (k.of == of || now - k.made < 3_600_000));
        let mut waiting = false;
        if !current && !self.settling(core) { waiting = self.want_personal(&profile, shows) && !today; }
        let Some(kept) = kept else { return (others, waiting) };
        // Begun since they were made.
        let own = OwnedIndex::new(&mine);
        let mut series = HashMap::new();
        let begun: HashSet<Who> = positions.iter().filter(|(_, p)| p["t"].as_i64().unwrap_or(0) > kept.until && meaningful(p)).filter_map(|(k, _)| who_of(ix, &own, &mine, shows, k, &mut series)).collect();
        let rows = shown(&kept.rows, featured, &others, &begun, |i| match i.key.split_once(':').filter(|(kind, _)| matches!(*kind, "movie" | "show")) {
            Some((_, id)) => id.parse().ok().and_then(card).or_else(|| i.card.clone().filter(|_| anything)),
            None => mine.iter().find(|o| o.card["key"] == i.key.as_str()).map(|o| o.card.clone()),
        });
        (woven(others, rows), waiting)
    }

    fn personal_kept(&self, name: &str) -> Option<Arc<Kept>> {
        let mut held = self.personal.kept.lock().unwrap();
        if let Some(k) = held.get(name) { return Some(k.clone()); }
        let kept: Arc<Kept> = Arc::new(serde_json::from_value(self.views.get(name)?).ok()?);
        held.insert(name.into(), kept.clone());
        Some(kept)
    }

    /// Has them made, soon. Whether that is still worth waiting for: not when something keeps it from being done.
    fn want_personal(&self, profile: &str, shows: bool) -> bool {
        let Some(core) = self.core() else { return false };
        let (since, idle) = {
            let mut wanted = self.personal.wanted.lock().unwrap();
            (*wanted.entry((profile.into(), shows)).or_insert_with(Instant::now), !self.personal.making.swap(true, Ordering::SeqCst))
        };
        if idle {
            let started = std::thread::Builder::new().name("jasktv-for-you".into()).spawn(move || {
                // The page that asked, its pictures and the rest of a start come first.
                std::thread::sleep(Duration::from_secs(if cfg!(target_os = "android") { 6 } else { 2 }));
                loop {
                    while crate::skips::playback_wanted() { std::thread::sleep(Duration::from_secs(3)); }
                    let api = &core.api;
                    let next = {
                        let wanted = api.personal.wanted.lock().unwrap();
                        let next = wanted.keys().next().cloned();
                        // Said while nobody can ask for more, or that would wait for a thread that is leaving.
                        if next.is_none() { api.personal.making.store(false, Ordering::SeqCst); }
                        next
                    };
                    let Some((profile, shows)) = next else { break };
                    // Whoever it was for has gone: theirs are made when they are back.
                    if core.link.profile() == profile { api.make_personal(&core, &profile, shows); }
                    api.personal.wanted.lock().unwrap().remove(&(profile, shows));
                }
                crate::give_back_memory();
            });
            if started.is_err() { self.personal.making.store(false, Ordering::SeqCst); }
        }
        since.elapsed() < Duration::from_secs(60)
    }

    fn make_personal(&self, core: &Core, profile: &str, shows: bool) {
        let Some(shared) = self.index() else { return };
        // A connection of its own: the pages don't wait for this one's questions.
        let Ok(ix) = Index::open(&self.dir, shared.logins.clone()) else { return };
        let mut facts: Facts = self.views.get(FACTS).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let short = self.make_personal_from(core, &ix, profile, shows, &facts);
        if shows || core.tmdb_key().is_empty() { return; }
        // Most films in a playlist are matched by a search, which says neither how long they are nor what kind: some more of
        // the best are asked for each time. Which ones has nothing to do with what was watched.
        let had = facts.len();
        self.learn(core, &ix, &mut facts);
        if facts.len() > had { self.views.put(FACTS, &json!(facts)); }
        if !short && facts.len() >= had + LEARN { self.make_personal_from(core, &ix, profile, shows, &facts); }
    }

    /// Returns whether there is a row of short films.
    fn make_personal_from(&self, core: &Core, ix: &Index, profile: &str, shows: bool, facts: &Facts) -> bool {
        let started = Instant::now();
        let mine = owned_snapshot(core);
        let positions = self.positions(core);
        let listed: HashSet<i64> = self.watchlisted(core, ix).into_iter().filter(|l| l.0 == shows).map(|l| l.1).collect();
        // Someone else took the device meanwhile: these are their positions.
        if core.link.profile() != profile { return true; }
        let anything = self.addons.has(core);
        let genres: HashMap<i64, u32> = if shows { HashMap::new() } else { facts.iter().map(|(id, f)| (*id, f.1)).collect() };
        // The rows ask after the same titles several times, and each answer is a large page to take apart.
        let pages: Mutex<HashMap<i64, Option<About>>> = Mutex::new(HashMap::new());
        let about = |id: i64, ask: bool| -> Option<About> {
            let query = if shows { SHOW_QUERY } else { FILM_QUERY };
            if let Some(a) = pages.lock().unwrap().get(&id).filter(|a| a.is_some() || !ask) { return a.clone(); }
            let a = {
                let path = format!("{}/{id}", if shows { "tv" } else { "movie" });
                if ask { tmdb(core, &path, query) } else { core.meta.kept_tmdb(&path, query) }
            }.map(|v| About::of(v, shows));
            pages.lock().unwrap().insert(id, a.clone());
            a
        };
        let list = |mut v: Value| match v.take() { Value::Array(a) => a, _ => vec![] };
        let of = seen(&positions);
        let ask = Ask {
            about: &about,
            series: &|id| tmdb(core, &format!("collection/{id}"), "").map_or_else(Vec::new, |mut v| list(v["parts"].take())),
            person: &|id, made| {
                let Some(mut v) = tmdb(core, &format!("person/{id}"), "append_to_response=combined_credits") else { return vec![] };
                let kind = if shows { "tv" } else { "movie" };
                let mut all = list(v["combined_credits"][if made { "crew" } else { "cast" }].take());
                // A small part, or a talk show, isn't what someone watches them for.
                all.retain(|t| t["media_type"] == kind && if made { t["job"] == if shows { "Creator" } else { "Director" } } else { t["order"].as_i64().unwrap_or(0) < 8 }
                    && !t["genre_ids"].as_array().is_some_and(|g| g.iter().any(|x| matches!(x.as_i64(), Some(10767 | 10763 | 10764)))));
                all
            },
            minutes: &|ids| {
                let mut out: HashMap<i64, i64> = facts.iter().map(|(id, f)| (*id, f.0)).filter(|f| f.1 > 0).collect();
                // Not held for long: whoever matches films waits.
                for some in ids.chunks(200) {
                    core.matcher.with_db(|db| {
                        let Ok(mut st) = db.prepare_cached("SELECT runtimeMinutes FROM canonical_movies WHERE tmdbId = ?") else { return };
                        for id in some { if let Ok(Some(m)) = st.query_row([id], |r| r.get::<_, Option<i64>>(0)) { if m > 0 { out.insert(*id, m); } } }
                    });
                }
                out
            },
            genres: &genres,
            anime: &|| core.anime.known_scores().as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect(),
        };
        let world = World::new(ix, &mine, shows, anything, ask, &positions, &listed, now_ms(), hash_of(profile));
        let rows = world.rows();
        let (day, short) = (world.day, rows.iter().any(|r| r.id == "for-you-short"));
        eprintln!("api: {} rows for {} made in {} ms", rows.len(), if shows { "shows" } else { "movies" }, started.elapsed().as_millis());
        let kept = Kept { day, seen: of.0, until: of.1, made: now_ms(), rows,
            of: hash_of((ix.fingerprint, mine.len(), mine.first().and_then(|o| o.card["added"].as_i64()), anything, core.tmdb_key().is_empty())) };
        let name = name_of(shows, profile);
        self.views.put(&name, &json!(kept));
        let mut held = self.personal.kept.lock().unwrap();
        // Only who is watching now is held.
        held.retain(|k, _| [false, true].iter().any(|s| *k == name_of(*s, profile)));
        held.insert(name, Arc::new(kept));
        short
    }

    /// Asks TMDB how long some of the best films are and of what kind, where nothing here says.
    fn learn(&self, core: &Core, ix: &Index, facts: &mut Facts) {
        if facts.len() >= MOST_FACTS { return; }
        let mut best: Vec<Candidate> = Vec::new();
        ix.weighed(false, 7.0, |w, tags| if tags.is_none_or(|t| t.len() < 3) && w.id < MADE_UP && !facts.contains_key(&w.id) { best.push(Candidate { w, genres: 0, own: None }) });
        best.sort_unstable_by(|a, b| b.liked().total_cmp(&a.liked()));
        for c in best.iter().take(if facts.is_empty() { LEARN_FIRST } else { LEARN }) {
            if crate::skips::playback_wanted() { return; }
            // Nobody answers: another time.
            let Some(v) = tmdb(core, &format!("movie/{}", c.w.id), "") else { return };
            facts.insert(c.w.id, (v["runtime"].as_i64().unwrap_or(0), names_of(&v["genres"])));
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The rows as the page has them: without what TMDB's rows and the banner show already, and what was begun since.
fn shown(rows: &[Row], featured: &[Value], others: &[Value], begun: &HashSet<Who>, card: impl Fn(&Item) -> Option<Value>) -> Vec<Value> {
    let there: Vec<&Value> = featured.iter().chain(others.iter().flat_map(|s| s["items"].as_array().into_iter().flatten())).collect();
    let keys: HashSet<&str> = there.iter().filter_map(|c| c["key"].as_str()).collect();
    let ids: HashSet<i64> = there.iter().filter_map(|c| c["tmdb"].as_i64()).collect();
    let mut out = crate::discovery::Shelves::default();
    for r in rows {
        let items = r.items.iter().filter(|i| !keys.contains(i.key.as_str())).filter_map(&card)
            .filter(|c| c["nsfw"] != true && c["tmdb"].as_i64().is_none_or(|id| !ids.contains(&id) && !begun.contains(&Who::Tmdb(id))) && !begun.contains(&Who::Own(c["key"].as_str().unwrap_or("").into())))
            .take(SHOWN).collect();
        out.add(&r.id, &r.title, "posters", r.least, items);
    }
    out.done()
}

#[cfg(test)]
mod tests {
    use super::*;
    use catalogue::Made;

    const NOW: i64 = 20_000 * DAY;

    fn login() -> Login { Login { uid: "pl".into(), url: String::new(), user: String::new(), pass: String::new(), agent: String::new(), name: "pl".into() } }

    fn info(tmdb: i64, title: &str, year: i64, genres: &str, language: &str, rating: f64) -> Info {
        Info { tmdb, title: title.into(), year: Some(year), poster: Some("/p.jpg".into()), rating: Some(rating), genres: genres.split(", ").filter(|g| !g.is_empty()).map(String::from).collect(),
            original_language: Some(language.into()), ..Default::default() }
    }

    /// A playlist with these films, or shows, each under its id.
    fn made(shows: bool, titles: &[Info]) -> Index {
        let made = Made::new(vec![login()]);
        made.at_once(|m| for t in titles { m.title(shows, t); m.copy(shows, 0, &t.tmdb.to_string(), t.tmdb, 1080, 0, &t.title); });
        made.index()
    }

    /// A film so far in, so many days ago; for a show, one of its episodes.
    fn at(key: &str, done: f64, days: i64) -> (String, Value) { (key.into(), json!({ "p": (done * 6_000_000.0) as i64, "d": 6_000_000, "t": NOW - days * DAY })) }

    /// What TMDB would say, and how long films are.
    #[derive(Default)]
    struct Said { about: HashMap<i64, About>, series: HashMap<i64, Vec<Value>>, person: HashMap<i64, Vec<Value>>, minutes: HashMap<i64, i64>, anime: HashMap<String, f64> }

    struct For<'a> { ix: &'a Index, mine: &'a [Owned], shows: bool, anything: bool, listed: &'a [i64], now: i64, whose: u64 }

    fn on<R>(f: &For, positions: &[(String, Value)], said: &Said, then: impl FnOnce(&World) -> R) -> R {
        let genres = HashMap::new();
        let ask = Ask { about: &|id, _| said.about.get(&id).cloned(), series: &|id| said.series.get(&id).cloned().unwrap_or_default(), person: &|id, _| said.person.get(&id).cloned().unwrap_or_default(),
            minutes: &|_| said.minutes.clone(), genres: &genres, anime: &|| said.anime.clone() };
        then(&World::new(f.ix, f.mine, f.shows, f.anything, ask, &positions.iter().cloned().collect(), &f.listed.iter().copied().collect(), f.now, f.whose))
    }

    fn films<'a>(ix: &'a Index) -> For<'a> { For { ix, mine: &[], shows: false, anything: false, listed: &[], now: NOW, whose: 0 } }
    fn rows(f: &For, positions: &[(String, Value)], said: &Said) -> Vec<Row> { on(f, positions, said, |w| w.rows()) }
    fn titles(rows: &[Row]) -> Vec<&str> { rows.iter().map(|r| r.title.as_str()).collect() }
    fn ids(r: &Row) -> Vec<i64> { r.items.iter().map(|i| i.key.split_once(':').unwrap().1.parse().unwrap()).collect() }
    fn listing(ids: impl IntoIterator<Item = i64>) -> Vec<Value> {
        ids.into_iter().map(|id| json!({ "id": id, "title": format!("T{id}"), "poster_path": "/p.jpg", "release_date": format!("{}-01-01", 1990 + id % 30), "vote_average": 7.0, "vote_count": 500 })).collect()
    }
    fn plain(ids: std::ops::Range<i64>) -> Vec<Info> { ids.map(|id| info(id, &format!("T{id}"), 2015, "", "en", 7.0)).collect() }

    #[test]
    fn what_is_put_forward_follows_what_was_liked_not_what_was_given_up_on() {
        let mut all = plain(1..60);
        all[0].title = "Liked".into();
        all[1].title = "Given Up".into();
        all[2].title = "Long Ago".into();
        all[3].nsfw = true;
        let ix = made(false, &all);
        let mut said = Said::default();
        // Twenty that go with it: one was seen, one is half way, one is for adults, one isn't in the playlist.
        said.about.insert(1, About { similar: listing([5, 4, 6, 2, 999, 7, 8, 9, 10, 11, 12, 13, 14]), ..About::default() });
        said.about.insert(2, About { similar: listing(20..40), ..About::default() });
        let seen = [at("movie|pl|1", 0.97, 2), at("movie|pl|2", 0.05, 0), at("movie|pl|5", 0.5, 1)];
        let got = rows(&films(&ix), &seen, &said);
        assert_eq!(titles(&got), ["Because you watched Liked"]);
        assert_eq!(ids(&got[0]), [6, 7, 8, 9, 10, 11, 12, 13, 14]);
        assert!(got[0].items.iter().all(|i| i.card.is_none()));
        // With add-ons what isn't in a playlist can be played too, and its card comes along.
        let got = rows(&For { anything: true, ..films(&ix) }, &seen, &said);
        assert_eq!(got[0].items.iter().find(|i| i.key == "movie:999").and_then(|i| i.card.as_ref()).map(|c| c["title"].clone()), Some(json!("T999")));
        // Nobody watched anything, and nothing is known: no rows, rather than thin ones.
        assert!(rows(&films(&ix), &[], &said).is_empty());
    }

    #[test]
    fn the_watchlist_counts_and_two_others_come_each_day() {
        let ix = made(false, &plain(1..200));
        let mut said = Said::default();
        for id in 1..=5 { said.about.insert(id, About { similar: listing(id * 20..id * 20 + 15), ..About::default() }); }
        let seen: Vec<_> = (1..=5).map(|id| at(&format!("movie|pl|{id}"), 1.0, 10)).collect();
        on(&For { listed: &[4], ..films(&ix) }, &seen, &said, |w| assert_eq!(w.liked[0].who, Who::Tmdb(4)));
        let day = |d: i64| rows(&For { now: NOW + d * DAY, ..films(&ix) }, &seen, &said).into_iter().map(|r| r.title).collect::<Vec<_>>();
        assert_eq!(day(0).len(), 2);
        assert_eq!(day(0), day(0), "the same all day");
        let days: HashSet<String> = (0..5).flat_map(day).collect();
        assert_eq!(days.len(), 5, "all of them have their turn");
        assert!(day(0).iter().all(|t| !day(1).contains(t)));
    }

    #[test]
    fn without_tmdb_the_catalogue_says_what_is_alike() {
        let mut all = vec![info(1, "Seed", 1995, "Crime, Thriller", "en", 8.0)];
        all.extend((10..22).map(|id| info(id, &format!("Close {id}"), 1990 + id % 8, "Thriller, Crime", "en", 7.0)));
        all.extend((30..50).map(|id| info(id, &format!("Other {id}"), 1995, "Comedy, Romance", "en", 8.4)));
        all.extend((50..60).map(|id| info(id, &format!("Partly {id}"), 1995, "Crime, Comedy, Family, Music", "en", 8.4)));
        let ix = made(false, &all);
        let got = rows(&films(&ix), &[at("movie|pl|1", 1.0, 1)], &Said::default());
        assert_eq!(titles(&got), ["Because you watched Seed"]);
        assert!(ids(&got[0]).iter().all(|id| (10..22).contains(id)), "{:?}", ids(&got[0]));
    }

    #[test]
    fn the_rest_of_a_series_is_whole_and_in_order() {
        let mut all = plain(1..40);
        for (n, id) in [(1, 101), (2, 102), (3, 103), (4, 104), (5, 105)] { all.push(info(id, &if n == 1 { "Night Train".to_string() } else { format!("Night Train {n}") }, 2000 + n, "", "en", 6.0)); }
        let ix = made(false, &all);
        let seen = [at("movie|pl|101", 1.0, 1)];
        // By its name, with nobody to ask.
        let got = rows(&films(&ix), &seen, &Said::default());
        assert_eq!((titles(&got), ids(&got[0])), (vec!["The rest of Night Train"], vec![102, 103, 104, 105]));
        // By TMDB, whose list isn't in order. What goes with the film doesn't take its parts.
        let mut said = Said::default();
        said.about.insert(101, About { series: Some((7, "Night Train Collection".into())), similar: listing([103, 1, 2, 3, 4, 5, 6, 7, 8, 9]), ..About::default() });
        said.series.insert(7, [105, 101, 104, 102, 103].iter().map(|id| json!({ "id": id, "title": "x", "poster_path": "/p", "release_date": format!("20{id}-01-01") })).collect());
        let got = rows(&films(&ix), &seen, &said);
        assert_eq!(titles(&got), ["Because you watched Night Train", "The rest of Night Train"]);
        assert_eq!((ids(&got[0]), ids(&got[1])), ((1..10).collect(), vec![102, 103, 104, 105]));
        // Three left are too few for a row.
        let got = rows(&films(&ix), &[at("movie|pl|101", 1.0, 1), at("movie|pl|102", 1.0, 1)], &said);
        assert!(!titles(&got).iter().any(|t| t.starts_with("The rest")));
        // Another film of the same name is no part of it.
        all.push(info(200, "Night Train", 1959, "", "en", 6.0));
        let two = made(false, &all);
        assert_eq!(ids(&rows(&films(&two), &seen, &Said::default())[0]), [102, 103, 104, 105]);
        for (name, of) in [("john wick: chapter 2", "john wick"), ("rocky iv", "rocky"), ("the godfather part ii", "the godfather"), ("blade runner 2049", "blade runner 2049"), ("se7en", "se7en")] { assert_eq!(series_of(name), of); }
    }

    #[test]
    fn a_director_they_come_back_to_and_a_kind_they_watch_far_more_of() {
        let mut all = plain(1..60);
        all.extend((100..140).map(|id| info(id, &format!("Old Scare {id}"), 1980 + id % 10, "Horror", "en", 7.0)));
        all.extend((140..180).map(|id| info(id, &format!("New Scare {id}"), 2015, "Horror", "en", 7.0)));
        all.extend((200..400).map(|id| info(id, &format!("Drama {id}"), 2018, "Drama", "en", 7.0)));
        let ix = made(false, &all);
        let mut said = Said::default();
        for id in 1..=2 { said.about.insert(id, About { people: vec![(77, "Ann Example".into(), true), (78, "Once Only".into(), id == 1)], ..About::default() }); }
        said.person.insert(77, listing(1..12));
        let seen: Vec<_> = (1..=2).map(|id| at(&format!("movie|pl|{id}"), 1.0, id)).chain((100..107).map(|id| at(&format!("movie|pl|{id}"), 1.0, 5))).collect();
        let got = rows(&films(&ix), &seen, &said);
        let all = titles(&got);
        assert!(all.contains(&"Because you watch Ann Example’s movies") && all.contains(&"Because you watch 1980s horror movies"), "{all:?}");
        let hers = got.iter().find(|r| r.id == "for-you-person-77").unwrap();
        assert_eq!(ids(hers), (3..12).collect::<Vec<_>>(), "without the two they saw");
        // Dramas are half of what there is: watching them says nothing.
        let seen: Vec<_> = (200..208).map(|id| at(&format!("movie|pl|{id}"), 1.0, 5)).collect();
        assert!(!titles(&rows(&films(&ix), &seen, &Said::default())).iter().any(|t| t.starts_with("Because you watch ")));
    }

    #[test]
    fn short_films_are_well_rated_unseen_and_others_tomorrow() {
        let mut all: Vec<Info> = plain(1..200);
        all[9].rating = Some(6.5);
        let ix = made(false, &all);
        let said = Said { minutes: (1..200).map(|id| (id, if id <= 120 { 90 } else if id < 160 { 130 } else { 20 })).collect(), ..Said::default() };
        let seen = [at("movie|pl|1", 0.4, 1)];
        let day = |d: i64| { let r = rows(&For { now: NOW + d * DAY, ..films(&ix) }, &seen, &said); assert_eq!(titles(&r), ["Short enough for tonight"]); ids(&r[0]) };
        assert!(day(0).iter().all(|id| *id <= 120 && *id != 1 && *id != 10));
        assert_ne!(day(0), day(1));
        assert_eq!(day(0), day(0));
        // How long a show's episodes are isn't known.
        assert!(rows(&For { shows: true, ..films(&ix) }, &[], &said).is_empty());
    }

    #[test]
    fn a_show_counts_from_its_second_episode_and_anime_goes_by_anilist() {
        let ix = made(true, &(1..30).map(|id| info(id, &format!("S{id}"), 2015, "Animation, Comedy", if id < 25 { "ja" } else { "en" }, 7.0)).collect::<Vec<_>>());
        let f = For { shows: true, ..films(&ix) };
        let said = Said { anime: [("show:9".to_string(), 95.0)].into(), ..Said::default() };
        on(&f, &[at("ep|pl|1/a", 1.0, 1), at("ep|pl|2/a", 1.0, 1), at("ep|pl|2/b", 1.0, 1)], &said, |w| {
            assert_eq!(w.liked.iter().map(|l| &l.who).collect::<Vec<_>>(), [&Who::Tmdb(2)]);
            assert_eq!(w.begun.len(), 2, "but neither is put forward");
        });
        let seen: Vec<_> = [1, 2].iter().flat_map(|s| ["a", "b"].map(|e| at(&format!("ep|pl|{s}/{e}"), 1.0, 1))).collect();
        on(&f, &seen, &said, |w| {
            let (id, title, _, items) = w.anime(&w.pool()).unwrap();
            assert_eq!((id.as_str(), title.as_str(), items[0].key.as_str()), ("anime", "Because you watch anime", "show:9"));
            assert!(items.iter().all(|i| i.key[5..].parse::<i64>().is_ok_and(|id| (3..25).contains(&id))));
        });
    }

    /// Someone with a media server and no playlist.
    #[test]
    fn your_own_files_are_enough() {
        let own = |id: i64, tmdb: Option<i64>| Owned { show: false, tmdb, own_key: String::new(), title_lower: format!("t{id}"), files: vec![json!({ "id": id.to_string(), "mediaKey": format!("own:{id}") })],
            card: json!({ "key": format!("own-{id}"), "title": format!("T{id}"), "tmdb": tmdb, "poster": "/p", "year": 2001, "rating": 7.5, "genres": ["Comedy"], "originalLanguage": "en", "show": false, "nsfw": id == 12 }) };
        let mine: Vec<Owned> = (1..14).map(|id| own(id, (id % 2 == 0).then_some(id))).collect();
        let ix = made(false, &[]);
        let got = rows(&For { mine: &mine, ..films(&ix) }, &[at("own:1", 1.0, 1), at("own:4", 0.3, 1)], &Said::default());
        assert_eq!(titles(&got), ["Because you watched T1"]);
        let keys: HashSet<&str> = got[0].items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys.len(), 10);
        assert!(!["own-1", "own-4", "own-12"].iter().any(|k| keys.contains(k)));
    }

    #[test]
    fn theirs_and_tmdbs_take_turns_and_no_title_comes_twice() {
        let shelf = |id: &str| json!({ "id": id });
        let order = |a: &[&str], b: &[&str]| woven(a.iter().map(|x| shelf(x)).collect(), b.iter().map(|x| shelf(x)).collect()).iter().map(|s| s["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let because = "for-you-because-1";
        assert_eq!(order(&["trending", "new", "popular"], &[because, "for-you-series", "for-you-because-2", "for-you-short", "for-you-taste"]),
            [because, "trending", "for-you-series", "new", "for-you-because-2", "popular", "for-you-short", "for-you-taste"]);
        assert_eq!(order(&["trending", "new"], &["for-you-short"]), ["trending", "for-you-short", "new"]);
        assert_eq!(order(&[], &[because]), [because]);

        let row = Row { id: because.into(), title: "Because".into(), least: 3, items: (1..=6).map(|id| Item { key: format!("movie:{id}"), card: None }).collect() };
        let card = |i: &Item| { let id: i64 = i.key[6..].parse().unwrap(); (id != 6).then(|| json!({ "key": i.key, "tmdb": id })) };
        let trending = [json!({ "id": "trending", "items": [{ "key": "movie:1", "tmdb": 1 }] })];
        let get = |begun: &[i64]| shown(std::slice::from_ref(&row), &[], &trending, &begun.iter().map(|id| Who::Tmdb(*id)).collect(), card);
        assert_eq!(get(&[2])[0]["items"].as_array().unwrap().iter().map(|c| c["tmdb"].as_i64().unwrap()).collect::<Vec<_>>(), [3, 4, 5], "one is in the row above, one was begun since, one has left the playlist");
        assert!(get(&[2, 3]).is_empty(), "too few are left");
    }

    #[test]
    fn a_new_day_or_something_watched_is_another_set() {
        let of = |all: &[(String, Value)]| seen(&all.iter().cloned().collect());
        let (one, more) = (of(&[at("movie|pl|1", 0.5, 1)]), of(&[at("movie|pl|1", 0.6, 0)]));
        assert_eq!(one.0, more.0, "getting on with it changes nothing");
        assert_ne!(one.0, of(&[at("movie|pl|1", 0.99, 0)]).0);
        assert_eq!(more.1, NOW);
        assert_eq!((name_of(false, "main"), name_of(true, "ab")), ("for-you-movies".into(), "for-you-shows?p=ab".into()));
    }

    /// What it costs with a large playlist: `cargo test --release … personal_rows_of_a_large_catalogue -- --ignored --nocapture`.
    /// JASKTV_CATALOGUE: a folder with a copy of a real one instead of 60,000 made-up films.
    #[test]
    #[ignore = "a measurement"]
    fn personal_rows_of_a_large_catalogue() {
        let kb = |what: &str| std::fs::read_to_string("/proc/self/status").unwrap_or_default().lines().find_map(|l| l.strip_prefix(what)?.split_whitespace().next()?.parse::<i64>().ok()).unwrap_or(0);
        const KINDS: [&str; 9] = ["Drama", "Comedy, Romance", "Crime, Thriller", "Horror", "Action, Adventure", "Animation, Family", "Documentary", "Science Fiction, Action", ""];
        let real = std::env::var("JASKTV_CATALOGUE").ok();
        let dir = real.clone().map(PathBuf::from).unwrap_or_else(|| {
            let m = Made::new(vec![login()]);
            m.at_once(|m| for id in 1..=60_000i64 {
                m.title(false, &Info { overview: Some("Someone goes somewhere and it isn't as they left it. ".repeat(6)), backdrop: Some(format!("https://image.example/b{id}.jpg")),
                    ..info(id, &format!("Film {}", id * 7919 % 60_000), 1960 + id * 31 % 66, KINDS[(id * 13 % 9) as usize], ["en", "en", "fr", "ja", "hi"][(id * 17 % 5) as usize], 4.0 + (id * 37 % 50) as f64 / 10.0) });
                for n in 0..=(id * 11 % 4) { m.copy(false, 0, &if n == 0 { id.to_string() } else { format!("{id}-{n}") }, id, 1080, id, "EN - A Film"); }
            });
            m.index();
            m.dir.clone()
        });
        let shared = Index::open(&dir, vec![login()]).unwrap();
        let watched: Vec<i64> = shared.leading(false, "rating > 7 AND year < 2000 AND instr(tags, 'thriller')", "rating", 25);
        let mut said = Said::default();
        said.minutes = (1..60_001).map(|id| (id, 70 + id % 90)).collect();
        // With a playlist's own keys, or as an add-on's where the real one's logins aren't known here.
        let seen: Vec<_> = watched.iter().enumerate().map(|(n, id)| at(&format!("add|x|movie:{id}|1080"), 1.0, n as i64)).collect();
        drop(shared);
        crate::give_back_memory();
        let before = kb("VmRSS:");
        let _ = std::fs::write("/proc/self/clear_refs", "5");
        for turn in 0..3 {
            let t = Instant::now();
            let ix = Index::open(&dir, vec![login()]).unwrap();
            let open = t.elapsed();
            let got = on(&films(&ix), &seen, &said, |w| {
                let mut last = t.elapsed();
                let mut step = |what: &str| { println!("  {what} {:.1} ms", (t.elapsed() - last).as_secs_f64() * 1e3); last = t.elapsed(); };
                step("what was watched");
                let pool = w.pool();
                step("weighing all of it");
                w.series();
                step("series");
                w.taste(&pool);
                step("taste");
                w.short(&pool);
                step("short");
                let _ = w.liked.first().map(|l| w.like(l, &pool).count());
                step("one like it");
                w.rows()
            });
            println!("turn {turn}: opened in {:.1} ms, all in {:.1} ms; {} films", open.as_secs_f64() * 1e3, t.elapsed().as_secs_f64() * 1e3, ix.count(false));
            if turn == 0 { for r in &got { println!("  {} ({}): {}", r.title, r.items.len(), r.items.iter().take(6).filter_map(|i| ix.info(false, i.key.split_once(':')?.1.parse().ok()?)).map(|i| format!("{} {}", i.title, i.year.unwrap_or(0))).collect::<Vec<_>>().join(" · ")); } }
            // What a page does with them each time.
            let t = Instant::now();
            let page = shown(&got, &[], &[], &HashSet::new(), |i| { let (info, q) = ix.listed(false, i.key.split_once(':')?.1.parse().ok()?)?; Some(info_card(&info, false, q)) });
            println!("  the page's cards in {:.2} ms, {} KB; kept as {} KB", t.elapsed().as_secs_f64() * 1e3, json!(page).to_string().len() >> 10, json!(got).to_string().len() >> 10);
        }
        println!("memory: {before} KB before, at most {} KB, ", kb("VmHWM:"));
        crate::give_back_memory();
        println!("{} KB after", kb("VmRSS:"));
        if real.is_none() { let _ = std::fs::remove_dir_all(dir); }
    }
}
