//! Signing in with a jaskTV on the same home network. A device whose sign-in page is open announces its code, its key and its
//! name (`_jasktv-in._tcp`, TXT c, k, n); every signed-in jaskTV that's open there asks whoever is at it, with three numbers
//! to pick from (see [Link::asks]). Nothing announced is a way in: the code only lets an account in to that device, and
//! what's sent back is sealed to its key.

use crate::link::Link;
use jasktv_engine::crypto;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const KIND: &str = "_jasktv-in._tcp.local.";
/// How long an account server keeps a code. A device that was switched off never says it stopped.
const LASTS: i64 = 10 * 60_000;

fn now() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) }

/// This device's code, announced for as long as this is held.
pub(crate) struct Said { daemon: mdns_sd::ServiceDaemon, name: String }

impl Said {
    pub(crate) fn new(code: &str, key: &str, name: &str) -> Option<Said> {
        let daemon = mdns_sd::ServiceDaemon::new().ok()?;
        let id = jasktv_engine::random_hex(4);
        let name: String = name.chars().take(40).collect();
        // A service has to have a port; nothing listens on this one.
        let info = mdns_sd::ServiceInfo::new(KIND, &format!("in-{id}"), &format!("jasktv-in-{id}.local."), "", 9, &[("c", code), ("k", key), ("n", name.as_str())][..]).ok()?.enable_addr_auto();
        let name = info.get_fullname().to_string();
        daemon.register(info).ok()?;
        Some(Said { daemon, name })
    }
}

impl Drop for Said {
    fn drop(&mut self) {
        if let Ok(gone) = self.daemon.unregister(&self.name) { let _ = gone.recv_timeout(Duration::from_millis(500)); }
        let _ = self.daemon.shutdown();
    }
}

/// What a device announced, as something to ask about; None when it isn't a code and a key.
fn asked(at: &str, code: &str, key: &str, name: &str) -> Option<Value> {
    let plain = code.len() == 8 && code.bytes().all(|b| b.is_ascii_alphanumeric()) && (40..=200).contains(&key.len());
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    plain.then(|| json!({ "at": at, "code": code, "key": key, "until": now() + LASTS, "choices": crypto::number_choices(&crypto::pair_fingerprint(key)),
        "name": if name.trim().is_empty() { "A device" } else { name.trim() } }))
}

/// Follows who is signing in on the home network, for as long as the process runs.
pub(crate) fn watch(daemon: &mdns_sd::ServiceDaemon, link: Arc<Link>) {
    let Ok(rx) = daemon.browse(KIND) else { return };
    std::thread::spawn(move || loop {
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(mdns_sd::ServiceEvent::ServiceResolved(info)) => {
                let text = |k: &str| info.get_property_val_str(k).unwrap_or("").to_string();
                let Some(new) = asked(info.get_fullname(), &text("c"), &text("k"), &text("n")) else { continue };
                // It's told again and again: one that's showing keeps its numbers.
                // One that closed without saying so, and now has another code, is asked about once.
                let from = json!(info.get_addresses().iter().map(|ip| ip.to_string()).min());
                link.nearby(|all| {
                    if all.iter().any(|a| a["code"] == new["code"]) { return; }
                    all.retain(|a| a["from"] != from || a["name"] != new["name"]);
                    if all.len() < 16 { let mut new = new; new["from"] = from; all.push(new); }
                });
            }
            Ok(mdns_sd::ServiceEvent::ServiceRemoved(_, at)) => link.nearby(|all| all.retain(|a| a["at"] != at.as_str())),
            Ok(_) => {}
            Err(e) if e.to_string().contains("disconnected") => return,
            Err(_) => link.nearby(|all| all.retain(|a| a["until"].as_i64().unwrap_or(0) > now())),
        }
    });
}

#[test]
fn only_a_code_and_a_key_are_asked_about() {
    let key = crypto::PairKey::new().public_text();
    let a = asked("x", "PJQPMWZN", &key, "Living room\n TV").unwrap();
    assert_eq!(a["name"], "Living room TV");
    let digits = crypto::pair_fingerprint(&key);
    assert!(a["choices"].as_array().unwrap().iter().any(|n| n == digits.as_str()));
    assert!(asked("x", "short", &key, "TV").is_none());
    assert!(asked("x", "PJQPMWZN", "", "TV").is_none());
}
