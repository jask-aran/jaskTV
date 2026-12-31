//! What the zedTV server's /api answers (rust/core/src/api.rs), as the client reads it.
use serde::{Deserialize, Serialize};

/// Safe subset of an account server's health. Library counts are grouped films and shows.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ServerStatus {
    pub name: String,
    pub reachable: bool,
    /// Since when it turns this device's secret down (unix ms).
    pub refused: Option<i64>,
    pub public: Option<bool>,
    pub library: Option<(u64, u64)>,
    pub prowlarr: Option<bool>,
    pub torrserver: Option<bool>,
    pub lists: usize,
    pub failed: usize,
    pub matching: MatchingSummary,
}

pub enum ServerState {
    Checking,
    Unavailable,
    Offline,
    /// It answers, but no longer takes this device's secret.
    Refused(String),
    Connected(ServerStatus),
}

/// Compact matching progress and match-rate summaries from core.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct MatchingSummary {
    pub film_summary: String,
    pub show_summary: String,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Card {
    pub key: String,
    pub title: String,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub year: Option<i64>,
    pub rating: Option<f64>,
    pub overview: Option<String>,
    pub rank: Option<i64>,
    pub tmdb: Option<i64>,
    pub show: bool,
    pub network: Option<String>,
    pub network_logo: Option<String>,
    pub status: Option<String>,
    pub quality: i64,
    pub genres: Vec<String>,
    pub owned: bool,
    /// Available from an IPTV playlist (browse's merged catalogue; home cards imply it).
    pub playlists: bool,
    pub mine: bool,
    pub logo: Option<String>,
    pub added: i64,
    pub activity: Option<TitleActivity>,
    /// TMDB's original language code ("ja", "en", …), when the metadata has been fetched.
    pub original_language: Option<String>,
    /// TMDB's adult flag; hidden by the Library's NSFW toggle unless shown.
    pub nsfw: bool,
    /// Files of it that are second copies, in the library it's in.
    pub spare: i64,
    /// Seen to the end by this profile; of a show, every episode that is in the library.
    pub watched: bool,
    /// Who made a film that is free to watch ("NASA"), for its poster's corner.
    pub maker: String,
}

/// By hand for `rating`. Every field is named, so a new one won't compile until it is here.
impl std::hash::Hash for Card {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        let Card { key, title, poster, backdrop, year, rating, overview, rank, tmdb, show, network, network_logo, status, quality, genres, owned,
            playlists, mine, logo, added, activity, original_language, nsfw, spare, watched, maker } = self;
        (key, title, poster, backdrop, year, rating.map(f64::to_bits), overview, rank).hash(h);
        (tmdb, show, network, network_logo, status, quality, genres, owned).hash(h);
        (playlists, mine, logo, added, activity.as_ref().map(|a| format!("{a:?}")), original_language, nsfw, spare, watched, maker).hash(h);
    }
}

impl Card {
    /// Animated Japanese titles are Anime: genre Animation with a Japanese original language.
    /// Older metadata without a language is treated as anime when it is Animation, so the
    /// filter still works before the metadata backfill reaches a title.
    pub fn anime(&self) -> bool {
        self.genres.iter().any(|g| g.eq_ignore_ascii_case("Animation"))
            && self.original_language.as_deref().is_none_or(|l| l.eq_ignore_ascii_case("ja"))
    }

    /// Whether it was seen to the end, as far as this card says. The library knows every episode of a show that's in it; of
    /// any other, that nothing comes after the one watched last.
    pub fn seen(&self) -> bool { self.watched || !(self.mine && self.show) && self.activity.as_ref().is_some_and(|a| a.completed) }

    /// The A–Z sort key: the title lower-cased once per sort (callers use
    /// `sort_by_cached_key`, so this runs once per card per cached listing build,
    /// not once per comparison or rebuild).
    pub fn title_sort_key(&self) -> String { self.title.to_lowercase() }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct CardArtwork {
    pub backdrop: Option<String>,
    pub logo: Option<String>,
}

/// One page of core's merged catalogue (`/api/browse`): canonical cards plus the filtered total.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BrowsePage {
    pub items: Vec<Card>,
    pub total: i64,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct TitleActivity {
    pub updated_at: i64,
    pub detail: Option<String>,
    pub episode_name: Option<String>,
    pub progress: f64,
    pub left: Option<String>,
    pub up_next: bool,
    pub completed: bool,
    pub state: String,
    pub new_episode: bool,
    /// The resume episode's still (the watching row's art), for the watchlist poster's inset preview.
    pub art: Option<String>,
}

/// One Discovery shelf. `items` is shared ownership, converted once when the home response
/// is parsed: every later clone of a shelf (the per-rebuild captures in `ui.rs`'s lazy shelf
/// mounting, `Home` equality checks in `load_home`) is then a refcount bump instead of a
/// deep copy of every card. The wire format is unchanged — the manual `Deserialize` below
/// reads exactly the JSON array the previous derived impl did, and `PartialEq` remains
/// content equality over the slice, so home-replacement invalidation is unaffected.
#[derive(Clone, Debug, PartialEq)]
pub struct Shelf { pub id: String, pub title: String, pub style: String, pub items: std::sync::Arc<[Card]> }

impl Default for Shelf {
    fn default() -> Self {
        Shelf { id: String::new(), title: String::new(), style: String::new(), items: Vec::new().into() }
    }
}

impl<'de> Deserialize<'de> for Shelf {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Identical wire shape to the previous derived impl: same field names, missing
        // fields default, unknown fields ignored.
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Wire {
            id: String,
            title: String,
            style: String,
            items: Vec<Card>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Shelf { id: wire.id, title: wire.title, style: wire.style, items: wire.items.into() })
    }
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Home { pub featured: Vec<Card>, pub shelves: Vec<Shelf>, pub all_title: String, pub catalogue_ready: bool, pub all: Vec<Card>, pub owned: Vec<Card>, pub cached: bool }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Playing {
    pub url: String,
    /// The host's room stream address while this is playing the host's stream; never saved as a file position.
    pub room_media: Option<String>,
    pub title: String,
    pub subtitle: Option<String>,
    pub media_key: String,
    pub intro: Option<[f64; 2]>,
    pub credits: Option<[f64; 2]>,
    pub next: Vec<Playing>,
    /// Where to start, ms.
    pub start: Option<i64>,
    /// Title identity for the player's Sources popover (stamped client-side at play time;
    /// absent for casts and other items with no title page).
    pub tmdb: Option<i64>,
    pub show: bool,
    pub season: Option<i64>,
    pub episode: Option<i64>,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Watching {
    pub key: String,
    pub card: Card,
    pub name: String,
    pub detail: Option<String>,
    pub art: Option<String>,
    pub progress: f64,
    pub left: Option<String>,
    pub play: Option<Playing>,
    pub up_next: bool,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub identity: String,
    pub updated_at: i64,
    pub episode_name: Option<String>,
    pub state: String,
    pub new_episode: bool,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Library { pub watching: Vec<Watching>, pub owned: Vec<Card>, pub watchlist: Vec<Card>, pub cached: bool }

/// One playlist core holds, as the settings list shows it (never its password).
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct PlaylistRow {
    pub uid: String, pub name: String, pub kind: String, pub url: String,
    pub username: String, pub mac_address: String, pub enabled: bool,
    /// How many of each, once its lists are here, and why one wouldn't come.
    pub channels: Option<usize>, pub films: Option<usize>, pub shows: Option<usize>, pub problem: Option<String>,
}

/// What there is to watch without any source of one's own. `full`: there is no other, and `discovery` is made of it.
/// `channels_on`: the channels are in Live TV.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Free { pub on: bool, pub chosen: bool, pub channels_on: bool, pub full: bool, pub channels: Vec<FreeChannel>, pub films: std::sync::Arc<[Card]>, pub discovery: Home }

/// What is on the free channels now, by their keys, and what is live among it, as the banner shows it.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct FreeNow { pub now: std::collections::HashMap<String, String>, pub event: Option<Card> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct FreeChannel { pub key: String, pub name: String, pub about: String, pub what: String, pub logo: String, pub country: String, pub language: String, pub owner: String }

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Position { pub p: i64, pub d: i64, pub t: i64 }

impl Position {
    pub fn finished(&self) -> bool { self.d > 0 && self.p as f64 / self.d as f64 > 0.95 }
    pub fn meaningful(&self) -> bool {
        self.finished() || self.p >= if self.d > 0 { (self.d / 10).clamp(30_000, 120_000) } else { 120_000 }
    }
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Person { pub id: i64, pub name: String, pub role: Option<String>, pub photo: Option<String> }

/// What TMDB has on a person: read straight from its `person/<id>?append_to_response=combined_credits`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PersonPage {
    pub name: String,
    pub photo: Option<String>,
    pub department: Option<String>,
    pub born: Option<String>,
    pub bio: Option<String>,
    pub credits: Vec<TitleRef>,
}

impl PersonPage {
    pub fn from_tmdb(v: &serde_json::Value) -> PersonPage {
        let s = |x: &serde_json::Value| x.as_str().filter(|t| !t.trim().is_empty()).map(String::from);
        let img = |x: &serde_json::Value, size: &str| x.as_str().filter(|p| p.starts_with('/')).map(|p| format!("https://image.tmdb.org/t/p/{size}{p}"));
        let department = s(&v["known_for_department"]);
        // An actor is known for their roles; a director or writer for what they made.
        let list = if department.as_deref().is_some_and(|d| d != "Acting") { &v["combined_credits"]["crew"] } else { &v["combined_credits"]["cast"] };
        let mut seen = std::collections::HashSet::new();
        let mut credits: Vec<(f64, TitleRef)> = list.as_array().into_iter().flatten().filter_map(|e| {
            let movie = match e["media_type"].as_str()? { "movie" => true, "tv" => false, _ => return None };
            let tmdb = e["id"].as_i64()?;
            // Talk shows and award nights list nearly everyone; they aren't what a person is known for.
            if !movie && e["genre_ids"].as_array().is_some_and(|g| g.iter().any(|x| matches!(x.as_i64(), Some(10767 | 10763 | 10764)))) { return None; }
            if !seen.insert((movie, tmdb)) { return None; }
            let title = s(&e[if movie { "title" } else { "name" }])?;
            let year = e[if movie { "release_date" } else { "first_air_date" }].as_str().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok());
            let votes = e["vote_count"].as_f64().unwrap_or(0.0);
            Some((votes, TitleRef { tmdb, movie, title, year, poster: img(&e["poster_path"], "w342"), rating: e["vote_average"].as_f64().filter(|r| *r > 0.0) }))
        }).collect();
        credits.sort_by(|a, b| b.0.total_cmp(&a.0));
        let born = match (s(&v["birthday"]), s(&v["place_of_birth"])) {
            (Some(d), Some(p)) => Some(crate::tf!("app.bornDatePlace", "date" => &d, "place" => &p)),
            (Some(d), None) => Some(crate::tf!("app.bornDate", "date" => &d)),
            (None, Some(p)) => Some(crate::tf!("app.bornPlace", "place" => &p)),
            _ => None,
        };
        PersonPage { name: s(&v["name"]).unwrap_or_default(), photo: img(&v["profile_path"], "w342"), department, born, bio: s(&v["biography"]),
            credits: credits.into_iter().take(40).map(|(_, r)| r).collect() }
    }
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct TitleRef { pub tmdb: i64, pub movie: bool, pub title: String, pub year: Option<i64>, pub poster: Option<String>, pub rating: Option<f64> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Review { pub author: String, pub text: String, pub rating: Option<f64> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Details {
    pub tmdb: i64,
    pub movie: bool,
    pub title: Option<String>,
    pub logo: Option<String>,
    pub backdrop: Option<String>,
    pub poster: Option<String>,
    pub year: Option<i64>,
    pub tagline: Option<String>,
    pub overview: Option<String>,
    pub age_rating: Option<String>,
    pub runtime: Option<i64>,
    pub tmdb_score: Option<f64>,
    /// Whose [tmdb_score] is, when it isn't TMDB's: "IMDb" with no TMDB key.
    pub rated_by: Option<String>,
    pub votes: Option<i64>,
    pub genres: Vec<String>,
    pub cast: Vec<Person>,
    pub crew: Vec<Person>,
    pub imdb: Option<String>,
    pub collection_name: Option<String>,
    pub collection: Vec<TitleRef>,
    pub recommendations: Vec<TitleRef>,
    pub review: Option<Review>,
    pub status: Option<String>,
    pub next_episode: Option<String>,
    pub networks: Vec<String>,
    pub seasons: Option<i64>,
    pub season_posters: std::collections::HashMap<i64, String>,
}

// "own" can contain explicit nulls (always for films). Match the server's episode
// label when the season is unknown, keeping an explicit season 0 for Specials.
fn season_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    Ok(Option::<i64>::deserialize(d)?.unwrap_or(1))
}

fn episode_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    Ok(Option::<i64>::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Episode {
    #[serde(deserialize_with = "season_number")]
    pub season: i64,
    #[serde(deserialize_with = "episode_number")]
    pub episode: i64,
    pub label: String,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub still: Option<String>,
    pub url: String,
    pub media_key: String,
    pub position: Option<Position>,
    pub intro: Option<[f64; 2]>,
    pub credits: Option<[f64; 2]>,
    /// Of the episode's copies, the one core plays.
    pub chosen: bool,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Copy {
    pub label: String, pub url: String, pub media_key: String, pub quality: i64, pub position: Option<Position>,
    /// The provider's own title for it ("4K-ES-HDR - …"), the playlist it's in, its container, when it was added.
    pub name: String, pub provider: String, pub ext: String, pub added: i64,
    /// What sets it apart, from the provider's tags: "Spanish · HDR · 4K".
    pub version: String,
    /// What the file is, when core has read it.
    pub probe: Option<Probe>,
}

/// /api/sources: one copy of a title, from wherever (see the server's api/sources.rs).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Source {
    pub key: String,
    /// "server", "jellyfin", "emby", "silo", "plex", "playlist", "addon" or "torrent".
    pub origin: String,
    /// "Your server", the playlist's name, or the torrent's indexer.
    pub from: String,
    /// What sets it apart: "Spanish · HDR · 4K", "1080p HDR".
    pub version: String,
    /// 4 = 4K, 3 = 1080p, 2 = 720p, 1 = SD, 0 = unknown.
    pub res: i64,
    pub resolution: i64,
    pub verified: bool,
    pub recommended: bool,
    pub preferred: bool,
    pub size: Option<f64>,
    pub seeders: Option<i64>,
    pub leechers: Option<i64>,
    /// A torrent in a debrid service's cache ("torbox", "premiumize", "realdebrid"); None when unknown or not checked.
    pub instant: Option<String>,
    /// A torrent: how it will stream ("great", "good", "slow", "poor", "dead"), by those who have it against what it needs a second.
    pub goes: Option<String>,
    /// The torrent to take, when one will do.
    pub pick: bool,
    pub file: Option<String>,
    pub container: Option<String>,
    /// A torrent of a whole season or show, from which the server takes this episode.
    pub pack: bool,
    /// An add-on's, which its service still has to fetch: playing it starts that.
    pub waiting: bool,
    /// An add-on's: how it did when it was last opened ("played", "refused", "fetching", "broken", "passed").
    pub did: Option<String>,
    /// Larger than the user wants picked by itself.
    pub over: bool,
    pub position: Option<Position>,
    pub probe: Option<Probe>,
    pub stream: bool,
    /// Can be saved to the server's library.
    pub server: bool,
    /// Can be saved on this device.
    pub device: bool,
    /// A file of your own: the device it is on, and whether that is this one.
    pub on: Option<String>,
    pub here: bool,
    /// Only reachable through the home server (own files, media servers, torrents), so an away line must carry it.
    pub home: bool,
    /// Why core chose this copy over the first, when the line to home is too slow for it.
    pub reason: Option<String>,
}

/// One of core's saved copies (/api/downloads): a download in flight, failed, or kept in its library.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct DownloadItem {
    pub id: String, pub kind: String, pub tmdb: Option<i64>, pub title: String, pub year: Option<i32>,
    pub season: Option<i32>, pub episode: Option<i32>, pub episode_title: Option<String>, pub label: String,
    pub poster: Option<String>, pub state: String, pub error: Option<String>, pub size: f64, pub got: f64, pub added: i64,
    /// The source media key this copy came from (matches a Source.key in /api/sources).
    pub source_key: Option<String>,
    /// Bytes per second measured by core over the last progress sample.
    pub speed: u64,
    /// Millisecond timestamp of the last progress update.
    pub updated_at: i64,
    /// Why a queued copy isn't fetched yet: "playing" (its playlist's stream is in use) or "refused" (the provider said
    /// no; core tries again), "network", "mobile", "full" or "folder".
    pub waiting: Option<String>,
    /// Its file, where that is.
    pub path: Option<String>,
    /// "gone" when that isn't there any more, "away" when its whole folder can't be reached.
    pub missing: Option<String>,
    /// How it plays, when it's finished.
    pub play: Option<String>,
    /// The device that sends it here.
    pub from: Option<String>,
    /// One that comes in many pieces: how many are here, of how many.
    pub pieces: Option<(f64, f64)>,
    /// The place it is at, for one that isn't this device's. The app fills it in.
    #[serde(skip)]
    pub at: Option<String>,
    /// On its way to the media server, or there too.
    pub copying: Option<Copying>,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Copying { pub state: String, pub waiting: Option<String>, pub to: String, pub moves: bool, pub got: f64, pub speed: u64, pub error: Option<String> }

/// /api/downloads: every place something is downloaded to. This device is the first.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct AllDownloads {
    pub places: Vec<DownloadPlace>,
    /// Where the Download button sends one: "here" or "server".
    pub to: String,
    pub mobile: bool,
    pub server: Option<String>,
    pub torrents_here: bool,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct DownloadPlace {
    /// "here", "server", or another device's id.
    pub id: String, pub name: String, pub kind: String,
    /// Another device's: only to look at.
    pub other: bool,
    /// It didn't answer, or hasn't yet.
    pub away: bool, pub asking: bool,
    pub folder: String, pub own_folder: bool, pub used: f64, pub free: f64,
    pub items: Vec<DownloadItem>,
    /// How many finished ones aren't in `items`.
    pub more: usize,
    pub storages: Vec<Storage>,
}

/// Where a phone can keep downloads: its own storage, or its card.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Storage { pub name: String, pub path: String }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Sources {
    pub sources: Vec<Source>,
    /// "off" (no Prowlarr), "not asked", or "done".
    pub torrents: String,
    /// The Stremio add-ons: "off" (none added), "not asked", or "done".
    pub addons: String,
    /// Add-ons that didn't answer, and those with nothing but torrents, which need a home server to play.
    #[serde(rename = "silentAddons")]
    pub silent_addons: Vec<String>,
    #[serde(rename = "torrentAddons")]
    pub torrent_addons: Vec<String>,
    /// Copies of this title (and episode) core is queuing, downloading or failed on, with progress and errors.
    pub saving: Vec<DownloadItem>,
}

/// /api/show-sources/<tmdb>: a show's sources grouped by copy, and per-episode counts by season.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowSources {
    pub sources: Vec<ShowSourceGroup>,
    pub seasons: Vec<ShowSeason>,
}

/// One copy/version a show is available as, across the episodes it covers.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowSourceGroup {
    /// "server", "jellyfin", "emby", "silo", "plex", or "pl:{uid}:{series}" — the id the per-season picker asks sizes for.
    pub id: String,
    pub origin: String,
    pub from: String,
    pub version: String,
    /// 4 = 4K, 3 = 1080p, 2 = 720p, 1 = SD, 0 = unknown (as `Source.res`).
    pub quality: i32,
    pub resolution: i64,
    pub episodes: usize,
    pub seasons: Vec<i64>,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowSeason {
    pub season: i64,
    pub episodes: Vec<ShowEpisodeSource>,
}

/// One episode's source count and best copy, for the show-level overview.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowEpisodeSource {
    pub season: i64,
    pub episode: i64,
    pub name: Option<String>,
    pub still: Option<String>,
    pub overview: Option<String>,
    pub sources: usize,
    pub best_resolution: i64,
    pub origins: ShowOriginCounts,
    /// This device's/account's saved position for the episode, when core has one (null: unwatched).
    pub position: Option<Position>,
    /// Core's watched flag for the episode, when it sends one (absent: use `position`).
    pub watched: bool,
    /// Core's recommended copy to download this episode with one tap, when one exists.
    pub default: Option<ShowDefaultSource>,
}

/// Core's one-tap download pick for an episode in /api/show-sources: ready to hand to /api/save.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowDefaultSource {
    pub key: String,
    pub version: String,
    pub origin: String,
    pub from: String,
    pub resolution: i64,
    pub size: u64,
    pub estimated: bool,
    pub episode_title: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowOriginCounts {
    pub server: usize,
    pub jellyfin: usize,
    pub emby: usize,
    pub silo: usize,
    pub plex: usize,
    pub playlist: usize,
}

/// /api/show-season-sources/<tmdb>/<season>: one season's episodes and the files each copy offers.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowSeasonSources {
    pub season: i64,
    pub episodes: Vec<ShowSeasonEpisode>,
    pub sources: Vec<ShowSeasonSource>,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowSeasonEpisode {
    pub season: i64,
    pub episode: i64,
    pub name: Option<String>,
    pub still: Option<String>,
    pub overview: Option<String>,
    /// This device's/account's saved position for the episode, when core has one (null: unwatched).
    pub position: Option<Position>,
    /// Core's watched flag for the episode, when it sends one (absent: use `position`).
    pub watched: bool,
}

/// One copy/version of a show season, with the files it has for this season's episodes.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowSeasonSource {
    pub id: String,
    pub origin: String,
    pub from: String,
    pub version: String,
    /// 4 = 4K, 3 = 1080p, 2 = 720p, 1 = SD, 0 = unknown (as `Source.res`).
    pub quality: i32,
    pub resolution: i64,
    pub episodes: usize,
    pub files: Vec<ShowSourceFile>,
}

/// One file one copy offers for one episode. `size` is core's estimate until `?sizes=1` probes it.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ShowSourceFile {
    pub key: String,
    pub episode: i64,
    pub name: Option<String>,
    pub file: String,
    pub resolution: i64,
    pub size: u64,
    pub estimated: bool,
    pub downloadable: bool,
    pub added: i64,
}

/// /api/probe: what a file actually is, read by the server's ffprobe.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Probe {
    pub duration: f64, pub video: Option<String>, pub audio: Option<String>, pub width: Option<i64>, pub height: Option<i64>,
    pub hdr: Option<String>, pub channels: Option<i64>, pub languages: Vec<String>, pub size: Option<f64>, pub bitrate: Option<f64>,
    #[serde(rename = "metadataOrigin")]
    pub metadata_origin: Option<String>,
}

impl Probe {
    /// "2160p · HEVC · HDR10 · 5.1 · 14.2 GB".
    pub fn line(&self) -> String {
        let res = self.height.map(|h| match self.width.unwrap_or(0) { w if w >= 3800 => "2160p".into(), w if w >= 2500 => "1440p".into(),
            w if w >= 1900 => "1080p".into(), w if w >= 1260 => "720p".into(), _ => format!("{h}p") });
        let codec = self.video.as_deref().map(|v| match v { "hevc" | "h265" => "HEVC".to_string(), "h264" => "H.264".into(), "av1" => "AV1".into(), o => o.to_uppercase() });
        let sound = self.channels.map(|c| match c { 8 => "7.1".to_string(), 6 => "5.1".into(), 2 => "Stereo".into(), 1 => "Mono".into(), n => format!("{n} ch") });
        let audio = self.audio.as_deref().map(|a| match a { "eac3" => "DD+".to_string(), "ac3" => "DD".into(), "aac" => "AAC".into(), "truehd" => "TrueHD".into(),
            "dts" => "DTS".into(), "opus" => "Opus".into(), o => o.to_uppercase() });
        let size = self.size.map(|b| if b >= 1e9 { format!("{:.1} GB", b / 1e9) } else { format!("{:.0} MB", b / 1e6) });
        let mins = (self.duration > 0.0).then(|| { let m = (self.duration / 60.0).round() as i64; if m >= 60 { format!("{}h {}m", m / 60, m % 60) } else { format!("{m}m") } });
        [res, codec, self.hdr.clone(), audio, sound, size, mins].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

/// /api/title: the page for one film or show.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct TitlePage {
    pub card: Card,
    pub details: Option<Details>,
    /// Your own files of it (an episode each for a show).
    pub own: Vec<Episode>,
    /// Films: the playlists' copies, best first.
    pub copies: Vec<Copy>,
    /// Shows: the best copy's episodes, in order.
    pub episodes: Vec<Episode>,
    pub continuation: Option<Watching>,
    pub recommended: Option<Watching>,
    /// There are Stremio add-ons, so there can be more sources than the copies here.
    pub addons: bool,
    /// Torrents can be looked for, and played.
    pub torrents: bool,
    /// What core didn't have at hand, which a second answer brings: "details" (TMDB's), "files" (all that can be played).
    pub coming: Vec<String>,
    #[serde(skip)]
    pub(crate) merged_cache: std::cell::RefCell<MergedCache>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MergedCache { key: Option<u64>, rows: Vec<(Episode, usize)> }
impl PartialEq for MergedCache { fn eq(&self, _: &Self) -> bool { true } }

#[cfg(test)]
thread_local! { static MERGE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn take_merge_builds() -> usize { MERGE_BUILDS.with(|c| c.replace(0)) }

impl TitlePage {
    fn merge_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.own.len(), self.episodes.len()).hash(&mut h);
        for e in self.own.iter().chain(&self.episodes) {
            (e.season, e.episode, e.chosen).hash(&mut h);
            e.position.as_ref().map(|p| (p.p, p.d, p.t)).hash(&mut h);
            for s in [Some(&e.label), e.name.as_ref(), e.overview.as_ref(), e.still.as_ref(), Some(&e.url), Some(&e.media_key)] {
                s.hash(&mut h);
            }
            e.intro.map(|v| [v[0].to_bits(), v[1].to_bits()]).hash(&mut h);
            e.credits.map(|v| [v[0].to_bits(), v[1].to_bits()]).hash(&mut h);
        }
        h.finish()
    }

    fn merged_rows(&self) -> Vec<(Episode, usize)> {
        #[cfg(test)]
        MERGE_BUILDS.with(|c| c.set(c.get() + 1));
        // There can be several library files for the same episode too. Keep their individual
        // playback keys in own/episodes for Sources, and just one entry in the queue.
        let mut out = std::collections::BTreeMap::new();
        for e in self.own.iter().chain(&self.episodes) {
            let key = (e.season == 0, e.season, e.episode); // Specials last
            let (o, n) = out.entry(key).or_insert_with(|| (e.clone(), 0));
            *n += 1;
            if o.name.is_none() { o.name = e.name.clone(); }
            if o.still.is_none() { o.still = e.still.clone(); }
            if o.overview.is_none() { o.overview = e.overview.clone(); }
            let at = |e: &Episode| e.position.as_ref().filter(|p| p.meaningful()).map_or(0, |p| p.t);
            // Core's choice is played, from where any copy was left. Without its word: the one watched last.
            let later = if at(e) > at(o) { e.position.clone() } else { o.position.clone() };
            if e.chosen && !o.chosen || at(e) > at(o) && !o.chosen {
                let (name, still, overview) = (o.name.take(), o.still.take(), o.overview.take());
                *o = e.clone();
                if o.name.is_none() { o.name = name; }
                if o.still.is_none() { o.still = still; }
                if o.overview.is_none() { o.overview = overview; }
            }
            if o.chosen { o.position = later; }
        }
        out.into_values().collect()
    }
}

/// The media servers zedTV can connect to, matching core's `Kind` (`rust/core/src/api/media_servers.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ServerKind { #[default] Jellyfin, Emby, Silo, Plex }
impl ServerKind {
    pub(crate) const ALL: [ServerKind; 4] = [ServerKind::Jellyfin, ServerKind::Emby, ServerKind::Silo, ServerKind::Plex];
    pub(crate) fn origin(self) -> &'static str {
        match self { ServerKind::Jellyfin => "jellyfin", ServerKind::Emby => "emby", ServerKind::Silo => "silo", ServerKind::Plex => "plex" }
    }
    pub(crate) fn label(self) -> &'static str {
        match self { ServerKind::Jellyfin => "Jellyfin", ServerKind::Emby => "Emby", ServerKind::Silo => "Silo", ServerKind::Plex => "Plex" }
    }
    pub(crate) fn prefix(self) -> &'static str {
        match self { ServerKind::Jellyfin => "jf-", ServerKind::Emby => "emby-", ServerKind::Silo => "silo-", ServerKind::Plex => "plex-" }
    }
    pub(crate) fn parse(origin: &str) -> Option<ServerKind> { ServerKind::ALL.into_iter().find(|k| k.origin() == origin) }
    /// Jellyfin and Silo approve a six-digit code; Emby and Plex sign in by password or token.
    pub(crate) fn quick_connect(self) -> bool { matches!(self, ServerKind::Jellyfin | ServerKind::Silo) }
    pub(crate) fn plex(self) -> bool { self == ServerKind::Plex }
    /// The old Jellyfin element keys stay for Jellyfin; the other kinds share their own.
    pub(crate) fn address_key(self) -> &'static str { if self == ServerKind::Jellyfin { "jellyfin-address" } else { "server-address" } }
    pub(crate) fn user_key(self) -> &'static str { if self == ServerKind::Jellyfin { "jellyfin-user" } else { "server-user" } }
    pub(crate) fn password_key(self) -> &'static str { if self == ServerKind::Jellyfin { "jellyfin-password" } else { "server-password" } }
}

/// Someone who watches here (/api/profiles). The first one has no name until it's given.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Profile { pub id: String, pub name: String, pub colour: usize, pub active: bool,
    /// How they want subtitles to look, once they've said.
    pub subtitles: Option<crate::subs::Style>,
    /// Their language: "auto" or a code (i18n.rs).
    pub language: String }

/// One of the user's Stremio add-ons (/api/addons). Its address stays in core: it often holds keys.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Addon { pub id: String, pub name: String, pub host: String }

/// One catalog row an add-on declares, and whether Home, Movies or Shows shows it.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct AddonCatalog { pub addon: String, pub id: String, pub name: String, pub kind: String, pub on: bool }

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Addons {
    pub addons: Vec<Addon>,
    /// The largest film to pick by itself, in GB; 0 for any.
    #[serde(rename = "largestGb")]
    pub largest_gb: u64,
    /// The add-ons' catalog rows; absent from an older server.
    pub catalogs: Vec<AddonCatalog>,
}

/// One of the three debrid services (/api/debrid), and whether it has a key. The key never comes back.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct DebridService { pub service: String, pub set: bool }

/// Which debrid service is active ("torbox", "premiumize", "realdebrid", or null), and all three services' state.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct DebridStatus { pub active: Option<String>, pub services: Vec<DebridService> }

/// One thing an import would bring over, named for the person rather than by its raw id.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ImportSample { pub what: String, pub name: String }

/// What an import preview would add, without having written anything yet; counts are in `summary`.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ImportPreview {
    pub plan: String,
    pub source: String,
    pub summary: serde_json::Value,
    pub warnings: Vec<String>,
    pub samples: Vec<ImportSample>,
    pub apply: bool,
}

/// What applying an import added, how many were already there, and which additions failed.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ImportReport {
    pub added: serde_json::Value,
    pub unchanged: u32,
    pub failed: Vec<serde_json::Value>,
}

/// Body of POST /api/import/preview: a Stremio sign-in, an IPTV link or login, or a Nuvio backup's details.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ImportPreviewRequest {
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    /// Which profile to import into; absent means the active one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Include credentials found in a Nuvio backup; unchecked by default.
    pub include_secrets: bool,
}

/// Body of POST /api/import/apply and /api/import/cancel: the plan id a preview returned.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ImportPlanRequest { pub plan: String }

/// A route's refusal: `{"error":"..."}` in a fixed sentence, never carrying a key or address.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ApiError { pub error: String }

/// The key that plays another episode as `key` plays its own, from the same add-on in the same version or the same torrent.
/// None for a key that is neither's.
pub fn follow_addon(key: &str, season: i64, episode: i64) -> Option<String> {
    // A torrent's: core looks whether the episode is in the same one (addons.rs).
    if let Some((title, hash)) = key.strip_prefix("tor|").and_then(|k| k.split_once('|')) {
        let tmdb = title.strip_prefix("show:")?.split(':').next()?;
        return Some(format!("tor|show:{tmdb}:{season}:{episode}|after.{}", hash.trim_start_matches("after.")));
    }
    let mut parts = key.strip_prefix("add|")?.split('|');
    let (addon, title, pick) = (parts.next()?, parts.next()?, parts.next()?);
    let tmdb = title.strip_prefix("show:")?.split(':').next()?;
    let pick = pick.rsplit_once('.').map_or(pick.to_string(), |(version, _)| format!("{version}."));
    Some(format!("add|{addon}|show:{tmdb}:{season}:{episode}|{pick}"))
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct GuideEpisode { pub season: i64, pub episode: i64, pub name: Option<String>, pub overview: Option<String>, pub still: Option<String>, pub air_date: Option<String> }


impl TitlePage {
    /// A show's episodes from every source, one per (season, episode): the copy core plays by itself, from
    /// where any of them was left; without core's word, your own file, else the playlist's. Each comes with how many sources have it. In season and episode order.
    pub fn waits_for(&self, what: &str) -> bool { self.coming.iter().any(|c| c == what) }

    pub fn merged(&self) -> Vec<(Episode, usize)> { self.merged_rows() }

    /// The merged episodes, rebuilt only when the page's episodes or their positions change.
    pub fn merged_ref(&self) -> std::cell::RefMut<'_, Vec<(Episode, usize)>> {
        let mut cache = self.merged_cache.borrow_mut();
        let key = self.merge_key();
        if cache.key != Some(key) {
            cache.rows = self.merged_rows();
            cache.key = Some(key);
        }
        std::cell::RefMut::map(cache, |c| &mut c.rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-31: a show watched in 4K from the playlist went on with a 1080p file only because that one was the user's own.
    #[test]
    fn an_episode_plays_the_copy_core_chose_and_not_always_the_own_file() {
        let row = |key: &str, chosen: bool, at: Option<(i64, i64)>| Episode { season: 3, episode: 4, media_key: key.into(), chosen,
            position: at.map(|(p, t)| Position { p, d: 3_000_000, t, ..Default::default() }), ..Default::default() };
        let page = |own: Episode, list: Episode| TitlePage { own: vec![own], episodes: vec![list], ..Default::default() }.merged();
        let got = page(Episode { name: Some("Stress".into()), ..row("own:a", false, None) }, row("ep|p|1/4", true, None));
        assert_eq!((got.len(), got[0].1, got[0].0.media_key.as_str(), got[0].0.name.as_deref()), (1, 2, "ep|p|1/4", Some("Stress")));
        // It goes on from where the other copy was left, and stays the chosen one.
        let got = page(row("own:a", false, Some((900_000, 50))), row("ep|p|1/4", true, None));
        assert_eq!((got[0].0.media_key.as_str(), got[0].0.position.as_ref().map(|p| p.p)), ("ep|p|1/4", Some(900_000)));
        let got = page(row("own:a", true, None), row("ep|p|1/4", false, Some((900_000, 50))));
        assert_eq!((got[0].0.media_key.as_str(), got[0].0.position.as_ref().map(|p| p.p)), ("own:a", Some(900_000)));
        // Without core's word, as it was.
        assert_eq!(page(row("own:a", false, None), row("ep|p|1/4", false, None))[0].0.media_key, "own:a");
    }

    #[test]
    fn merged_ref_rebuilds_when_an_episode_string_changes_in_place() {
        let mut page = TitlePage {
            own: vec![Episode { season: 1, episode: 1, label: "Old".into(), media_key: "own:old".into(), ..Default::default() }],
            ..Default::default()
        };
        {
            let rows = page.merged_ref();
            assert_eq!(rows[0].0.label, "Old");
        }
        // Same allocation and length: a cache keyed by the string's address and size would miss these edits.
        page.own[0].label.replace_range(0..3, "New");
        page.own[0].media_key.replace_range(4..7, "new");
        let rows = page.merged_ref();
        assert_eq!(rows[0].0.label, "New", "the cached rows kept the old label");
        assert_eq!(rows[0].0.media_key, "own:new", "the cached rows kept the old media key");
    }

    #[test]
    fn the_next_episode_stays_with_its_addon() {
        assert_eq!(follow_addon("add|ab|show:7:1:1|4.g.f", 1, 2).as_deref(), Some("add|ab|show:7:1:2|4.g."));
        assert_eq!(follow_addon("add|any|show:7:1:9|h1080", 2, 1).as_deref(), Some("add|any|show:7:2:1|h1080"));
        assert_eq!(follow_addon("tor|show:7:1:1|aa11", 1, 2).as_deref(), Some("tor|show:7:1:2|after.aa11"));
        assert_eq!(follow_addon("tor|show:7:1:2|after.aa11", 1, 3).as_deref(), Some("tor|show:7:1:3|after.aa11"));
        assert!(follow_addon("tor|movie:7|aa11", 1, 2).is_none());
        assert!(follow_addon("ep|a|1/2", 1, 2).is_none() && follow_addon("add|ab|movie:7|4.g.f", 1, 2).is_none());
    }

    #[test]
    fn shelf_wire_format_and_equality_unchanged() {
        // Same JSON shape as the previous derived impl: field names verbatim, unknown
        // fields ignored, missing fields default.
        let s: Shelf = serde_json::from_str(r#"{"id":"a","title":"T","style":"wide","items":[{"key":"k1","title":"One"}],"extra":1}"#).unwrap();
        assert_eq!((s.id.as_str(), s.title.as_str(), s.style.as_str()), ("a", "T", "wide"));
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].title, "One");
        let empty: Shelf = serde_json::from_str("{}").unwrap();
        assert!(empty.id.is_empty() && empty.items.is_empty());
        // Content equality (load_home's replacement gate) and cheap cloning hold.
        let a: Shelf = serde_json::from_str(r#"{"id":"a","items":[{"key":"k"}]}"#).unwrap();
        let b = a.clone();
        assert_eq!(a, b);
        assert!(std::sync::Arc::ptr_eq(&a.items, &b.items));
    }

    #[test]
    fn old_addon_and_source_json_still_reads() {
        // Answers from before catalogs and instant existed must parse with those fields empty.
        let addons: Addons = serde_json::from_str(r#"{"addons":[{"id":"a","name":"Lists","host":"lists.example"}],"largestGb":12}"#).unwrap();
        assert_eq!((addons.addons.len(), addons.largest_gb, addons.catalogs.len()), (1, 12, 0));
        let source: Source = serde_json::from_str(r#"{"key":"k","origin":"torrent","from":"Index","version":"1080p","res":3,"resolution":1080}"#).unwrap();
        assert_eq!((source.key.as_str(), source.origin.as_str(), source.instant), ("k", "torrent", None));
    }

    #[test]
    fn missing_or_null_instant_reads_as_not_instant() {
        // Old servers omit the field; a server with no debrid check sends null. Neither is an Instant badge.
        let missing: Source = serde_json::from_str(r#"{"key":"t","origin":"torrent"}"#).unwrap();
        let null: Source = serde_json::from_str(r#"{"key":"t","origin":"torrent","instant":null}"#).unwrap();
        let instant: Source = serde_json::from_str(r#"{"key":"t","origin":"torrent","instant":"torbox"}"#).unwrap();
        assert_eq!(missing.instant, None);
        assert_eq!(null.instant, None);
        assert_eq!(instant.instant.as_deref(), Some("torbox"));
    }

    #[test]
    fn addon_catalogs_and_instant_round_trip() {
        let addons = Addons {
            addons: vec![Addon { id: "a".into(), name: "Lists".into(), host: "lists.example".into() }],
            largest_gb: 8,
            catalogs: vec![AddonCatalog { addon: "a".into(), id: "new".into(), name: "New".into(), kind: "series".into(), on: false }],
        };
        let json = serde_json::to_string(&addons).unwrap();
        assert!(json.contains("\"largestGb\":8") && json.contains("\"catalogs\":["));
        assert_eq!(serde_json::from_str::<Addons>(&json).unwrap(), addons);
        let source = Source { key: "tor|movie:1|h".into(), origin: "torrent".into(), instant: Some("premiumize".into()), ..Default::default() };
        let json = serde_json::to_string(&source).unwrap();
        assert!(json.contains("\"instant\":\"premiumize\""));
        assert_eq!(serde_json::from_str::<Source>(&json).unwrap(), source);
    }

    #[test]
    fn debrid_and_import_answers_round_trip() {
        let status: DebridStatus = serde_json::from_str(
            r#"{"active":"torbox","services":[{"service":"torbox","set":true},{"service":"premiumize","set":false},{"service":"realdebrid","set":false}]}"#,
        ).unwrap();
        assert_eq!((status.active.as_deref(), status.services.len(), status.services[0].set), (Some("torbox"), 3, true));
        assert_eq!(serde_json::from_str::<DebridStatus>(&serde_json::to_string(&status).unwrap()).unwrap(), status);
        let preview: ImportPreview = serde_json::from_str(concat!(
            r#"{"plan":"p1","source":"stremio","expires":1700000000000,"summary":{"addons":2,"playlists":0,"saved":1,"watched":3,"#,
            r#""progress":1,"secrets":4,"skipped":1},"warnings":["Skipped 1 item(s)."],"#,
            r#""samples":[{"what":"addon","name":"lists.example"}],"apply":true}"#,
        )).unwrap();
        assert_eq!((preview.plan.as_str(), preview.source.as_str(), preview.samples[0].what.as_str(), preview.apply), ("p1", "stremio", "addon", true));
        assert_eq!(preview.summary["watched"].as_u64(), Some(3));
        assert_eq!(serde_json::from_str::<ImportPreview>(&serde_json::to_string(&preview).unwrap()).unwrap(), preview);
        let report: ImportReport = serde_json::from_str(
            r#"{"added":{"addons":1,"playlists":0,"saved":1,"watched":0,"progress":0,"secrets":0,"skipped":0},"unchanged":2,"failed":[{"what":"addon","name":"x","why":"broken"}]}"#,
        ).unwrap();
        assert_eq!((report.unchanged, report.failed.len(), report.failed[0]["why"].as_str()), (2, 1, Some("broken")));
        assert_eq!(serde_json::from_str::<ImportReport>(&serde_json::to_string(&report).unwrap()).unwrap(), report);
    }

    #[test]
    fn import_requests_and_server_errors_decode_and_round_trip() {
        let req: ImportPreviewRequest = serde_json::from_str(
            r#"{"source":"iptv","link":"http://example.invalid/get.php","includeSecrets":true,"unknown":1}"#,
        ).unwrap();
        assert_eq!((req.source.as_str(), req.link.as_deref(), req.include_secrets), ("iptv", Some("http://example.invalid/get.php"), true));
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"includeSecrets\":true") && !json.contains("mac") && !json.contains("\"email\""));
        assert_eq!(serde_json::from_str::<ImportPreviewRequest>(&json).unwrap(), req);
        // A Stremio sign-in leaves unused fields absent, and secrets stay off unless asked for.
        let bare: ImportPreviewRequest = serde_json::from_str(r#"{"source":"stremio","email":"a@b","password":"x"}"#).unwrap();
        assert!(!bare.include_secrets && bare.profile.is_none() && bare.mac.is_none() && bare.link.is_none());
        let plan: ImportPlanRequest = serde_json::from_str(r#"{"plan":"abc"}"#).unwrap();
        assert_eq!(serde_json::from_str::<ImportPlanRequest>(&serde_json::to_string(&plan).unwrap()).unwrap(), plan);
        let err: ApiError = serde_json::from_str(r#"{"error":"That key didn’t work.","extra":1}"#).unwrap();
        assert_eq!(err.error, "That key didn’t work.");
        assert_eq!(serde_json::from_str::<ApiError>(&serde_json::to_string(&err).unwrap()).unwrap(), err);
    }

    /// The person page's birth line is translated as one template per form, with the date and place kept verbatim.
    #[test]
    fn a_persons_birth_line_uses_the_chosen_language() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        struct RestoreEnglish;
        impl Drop for RestoreEnglish { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
        let _restore = RestoreEnglish;
        let born = |birthday: Option<&str>, place: Option<&str>| {
            let mut v = serde_json::json!({ "name": "Ada" });
            if let Some(d) = birthday { v["birthday"] = serde_json::json!(d); }
            if let Some(p) = place { v["place_of_birth"] = serde_json::json!(p); }
            PersonPage::from_tmdb(&v).born
        };
        use crate::i18n::{install, LanguagePref};
        for (pref, both, date, place) in [
            (LanguagePref::En, "Born 1970-01-01 in London", "Born 1970-01-01", "Born in London"),
            (LanguagePref::Es, "Nació el 1970-01-01 en London", "Nació el 1970-01-01", "Nació en London"),
            (LanguagePref::Fr, "Né le 1970-01-01 à London", "Né le 1970-01-01", "Né à London"),
            (LanguagePref::De, "Geboren am 1970-01-01 in London", "Geboren am 1970-01-01", "Geboren in London"),
            (LanguagePref::PtBr, "Nasceu em 1970-01-01, em London", "Nasceu em 1970-01-01", "Nasceu em London"),
        ] {
            install(pref);
            assert_eq!(born(Some("1970-01-01"), Some("London")).as_deref(), Some(both), "{pref:?} with date and place");
            assert_eq!(born(Some("1970-01-01"), None).as_deref(), Some(date), "{pref:?} with date only");
            assert_eq!(born(None, Some("London")).as_deref(), Some(place), "{pref:?} with place only");
        }
        install(LanguagePref::En);
        assert_eq!(born(None, None), None);
    }
}
