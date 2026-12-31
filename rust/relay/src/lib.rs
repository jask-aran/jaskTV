//! zedTV Relay: takes the one stream a host's app uploads for a room and copies it to many viewers in browsers. It never
//! decodes or decrypts anything; parts are sealed by the host and are passed on as shared memory.
pub mod choose;
pub mod limits;
pub mod room;
pub mod server;
mod session;
pub mod wire;
