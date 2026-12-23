//! Share a cache miss (including a failed fetch) with concurrent readers of the same file.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub struct Flights<T>(Mutex<HashMap<PathBuf, Arc<OnceLock<Option<T>>>>>);

impl<T: Clone> Flights<T> {
    pub fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    pub fn get(&self, file: PathBuf, fetch: impl FnOnce() -> Option<T>) -> Option<T> {
        let slot = self
            .0
            .lock()
            .unwrap()
            .entry(file.clone())
            .or_default()
            .clone();
        // No global lock during network or disk I/O. Recheck the cache inside fetch.
        let result = slot.get_or_init(fetch);
        let mut active = self.0.lock().unwrap();
        if active.get(&file).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
            active.remove(&file);
        }
        drop(active);
        result.clone()
    }
}
