//! Watching together: `state` decides, from messages and times alone; `net` carries them between devices.
#![allow(dead_code)] // until the app uses it (rooms/net.rs)
pub mod net;
pub mod relay;
pub mod share;
pub mod state;
