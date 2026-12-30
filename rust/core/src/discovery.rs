//! What Discovery is put together from. Every shelf goes through [`Shelves`], whoever has the titles: TMDB's lists and a
//! playlist's own words (`Api::home`), and what is free to watch ([`free`]). Another kind of row is one more `add`.
//!
//! The hand-picked ones are in free/collections.json: the films of the featured banner, and collections of them. A film
//! in none of the collections is in the last row, so that nothing is left out.
use crate::free::{card, films};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::OnceLock;

/// Shelves in the order they are shown, as the apps read them.
#[derive(Default)]
pub struct Shelves(Vec<Value>);

impl Shelves {
    /// Adds one, unless it has fewer than `least` titles. `style` is "posters" or "wide".
    pub fn add(&mut self, id: &str, title: &str, style: &str, least: usize, items: Vec<Value>) {
        if items.len() >= least.max(1) { self.0.push(json!({ "id": id, "title": title, "style": style, "items": items })); }
    }

    pub fn is_empty(&self) -> bool { self.0.is_empty() }

    pub fn done(self) -> Vec<Value> { self.0 }
}

#[derive(Deserialize, Default)]
struct Picks { featured: Vec<String>, collections: Vec<Collection> }

#[derive(Deserialize)]
struct Collection { id: String, title: String, films: Vec<String> }

fn picks() -> &'static Picks {
    static ALL: OnceLock<Picks> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(include_str!("free/collections.json")).unwrap_or_default())
}

fn cards(ids: &[String]) -> Vec<Value> { ids.iter().filter_map(|id| films().iter().find(|f| f.id == *id)).map(card).collect() }

/// The free films good enough for the featured banner.
pub fn featured() -> Vec<Value> { cards(&picks().featured) }

/// Discovery for someone who has added nothing.
pub fn free() -> Value {
    let mut shelves = Shelves::default();
    for c in &picks().collections { shelves.add(&c.id, &c.title, "posters", 1, cards(&c.films)); }
    let rest = films().iter().filter(|f| !picks().collections.iter().any(|c| c.films.contains(&f.id))).map(card).collect();
    shelves.add("more", "More free movies", "posters", 1, rest);
    json!({ "featured": featured(), "shelves": shelves.done() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_collection_is_of_films_there_are() {
        let read: Picks = serde_json::from_str(include_str!("free/collections.json")).expect("collections.json");
        assert!(!read.featured.is_empty() && !read.collections.is_empty());
        let known: HashSet<&str> = films().iter().map(|f| f.id.as_str()).collect();
        let mut shown = HashSet::new();
        for c in &read.collections {
            assert!(!c.id.is_empty() && !c.title.trim().is_empty() && c.films.len() >= 4, "{} is too thin", c.id);
            // One row each: a row's cards are told apart by the film alone.
            for id in &c.films { assert!(known.contains(id.as_str()) && shown.insert(id.as_str()), "{}: {id}", c.id); }
        }
        assert_eq!(read.collections.iter().map(|c| &c.id).collect::<HashSet<_>>().len(), read.collections.len());
        for id in &read.featured {
            let film = films().iter().find(|f| f.id == *id).unwrap_or_else(|| panic!("featured: {id}"));
            assert!(film.backdrop.starts_with("https://") || film.backdrop.starts_with('/'), "{id} has no picture for the banner");
            // NASA's stills are at most 800 wide, and across a whole screen they show it.
            assert!(film.poster != film.backdrop, "{id} has a still only, too small for the banner");
        }
    }

    #[test]
    fn every_free_film_is_in_one_row() {
        let all = free();
        let rows = all["shelves"].as_array().unwrap();
        let keys: Vec<&str> = rows.iter().flat_map(|r| r["items"].as_array().unwrap()).map(|c| c["key"].as_str().unwrap()).collect();
        assert_eq!((keys.len(), keys.iter().collect::<HashSet<_>>().len()), (films().len(), films().len()));
        assert_eq!(all["featured"].as_array().unwrap().len(), picks().featured.len());
    }

    #[test]
    fn a_thin_shelf_is_left_out() {
        let mut s = Shelves::default();
        s.add("a", "A", "posters", 1, vec![]);
        s.add("b", "B", "posters", 4, vec![json!({}); 3]);
        assert!(s.is_empty());
        s.add("c", "C", "wide", 4, vec![json!({}); 4]);
        assert_eq!(s.done().iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), ["c"]);
    }
}
