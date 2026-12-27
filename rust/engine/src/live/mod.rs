//! Which live channel is showing what. A provider's live list mixes real channels (each in many copies), numbered
//! event slots renamed for each game, 24/7 loops, radio and divider rows. This sorts them out and joins them to
//! what should be on: the guide's programmes and the sports schedules. Sport and other TV go through the same steps.
//!
//!  - [`names`]: a provider's name, cleaned, and the keys names are compared by.
//!  - [`classify`]: what a stream is (channel, event slot, loop, radio, divider), its region and genre.
//!  - [`identity`]: the real channel a name or guide id means (IPTV-org's public catalogue).
//!  - [`channels`]: one [`channels::LiveChannel`] per real channel, holding all its copies.
//!  - [`lineup`]: the channels each country knows, in its order, and which of the provider's are they.
//!  - [`schedule`]: the sports schedules, read into [`events::SportEvent`]s.
//!  - [`season`]: a sport's whole season: rounds, winners, tables, playoffs.
//!  - [`events`]: whether a slot name or programme title names an event, and when it is on.
//!  - [`find`]: the join: [`find::Listing`]s, each with its ways to watch, strongest evidence first.
//!
//! Pure: no network, no files, no clock (callers pass the time).

pub mod channels;
pub mod circuits;
pub mod classify;
pub mod events;
pub mod find;
pub mod identity;
pub mod lineup;
pub mod more;
pub mod names;
pub mod round;
pub mod schedule;
pub mod season;

#[cfg(test)]
mod real_data;

/// A pattern compiled once. Patterns are case-insensitive only where they say so.
macro_rules! rx {
    ($name:ident, $pattern:expr) => {
        fn $name() -> &'static regex::Regex {
            static CELL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            CELL.get_or_init(|| regex::Regex::new($pattern).expect("pattern"))
        }
    };
}
pub(crate) use rx;
