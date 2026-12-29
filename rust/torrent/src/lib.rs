//! jaskTV's own torrent engine. It's made for watching: a film starts, and goes on after a jump, as soon as the people who
//! have it can send that part.
//!
//! Give [`Engine::open_magnet`] a magnet, ask the [`Torrent`] for its files, and read one from anywhere in it. Everything
//! else (finding people, asking them, checking what comes, keeping it on disk) goes by where the reading is.
//!
//! What it doesn't do: take connections from others, uTP, encrypted connections, and torrents of the second kind (BEP 52).
pub mod bencode;
mod engine;
mod find;
pub use find::{count, Count};
pub mod meta;
pub mod plan;
pub mod store;
pub mod wire;
pub use engine::{Engine, File, Options, Reader, Stats, Torrent};
