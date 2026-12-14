//! What the jaskTV server's /api answers (rust/core/src/api.rs), as the client reads it.
use serde::Deserialize;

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
    pub mine: bool,
    pub logo: Option<String>,
    pub added: i64,
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Shelf { pub id: String, pub title: String, pub style: String, pub items: Vec<Card> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Home { pub featured: Vec<Card>, pub shelves: Vec<Shelf>, pub all_title: String, pub all: Vec<Card>, pub owned: Vec<Card> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Playing {
    pub url: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub media_key: String,
    pub intro: Option<[f64; 2]>,
    pub credits: Option<[f64; 2]>,
    pub next: Vec<Playing>,
    /// Where to start, ms.
    pub start: Option<i64>,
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
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Library { pub watching: Vec<Watching>, pub owned: Vec<Card> }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Position { pub p: i64, pub d: i64, pub t: i64 }

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Person { pub id: i64, pub name: String, pub role: Option<String>, pub photo: Option<String> }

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
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Episode {
    pub season: i64,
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
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Copy { pub label: String, pub url: String, pub media_key: String, pub quality: i64, pub position: Option<Position> }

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
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct GuideEpisode { pub season: i64, pub episode: i64, pub name: Option<String>, pub overview: Option<String>, pub still: Option<String>, pub air_date: Option<String> }

/// /api/probe: the file behind a media key.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Probe { pub duration: f64, pub video: Option<String>, pub audio: Option<String>, pub width: Option<i64>, pub height: Option<i64> }
