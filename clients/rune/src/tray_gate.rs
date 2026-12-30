//! Windows' tray asks core for its glance through here: the poll and the first menu both gate on the window's first
//! picture. Tests on every computer compile and call this same gate.
//!
//! A window waits for its first picture before the media library is read; a tray with no window has none to wait for.

#[cfg(test)]
thread_local! {
    /// Counts the glances Windows' tray path asked core for on this test thread, apart from other tests.
    pub(crate) static GLANCES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether the tray may read core's glance now, and the answer: `None` while a window waits for its first picture.
/// `tray::follow` calls this each pass; `tray::show` calls `show_glance` for its first menu.
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn follow_glance(windowless: bool) -> Option<Option<serde_json::Value>> {
    if !crate::startup::glance_ready(windowless) { return None; }
    #[cfg(test)]
    GLANCES.with(|c| c.set(c.get() + 1));
    Some(jasktv_core::glance())
}

/// What `tray::show` builds its first menu from: no core glance before a window's first picture.
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn show_glance(windowless: bool) -> Option<serde_json::Value> {
    follow_glance(windowless).flatten()
}

/// The glances this test thread has asked core for, through the tray gate.
#[cfg(test)]
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn glances() -> usize { GLANCES.with(|c| c.get()) }
