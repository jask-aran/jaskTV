//! Names shown to people. Routing always uses the full device id.
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

type Client = (&'static str, String);
static CLIENT: OnceLock<Client> = OnceLock::new();

#[cfg(any(target_os = "android", test))]
fn android(kind: &str, name: &str) -> Client {
    let (kind, fallback) = match kind {
        "tv" => ("tv", "Android TV"),
        "tablet" => ("tablet", "Android tablet"),
        _ => ("phone", "Android phone"),
    };
    (kind, clean(name).unwrap_or_else(|| fallback.into()))
}

static INSTALL: OnceLock<String> = OnceLock::new();

/// `install`: what Android knows this app on this device by, which stays when it is installed again. Only its hash is used.
#[cfg(target_os = "android")]
pub fn set_android_client(kind: &str, name: &str, install: &str) {
    let _ = CLIENT.set(android(kind, name));
    if let Some(mark) = mark(install) { let _ = INSTALL.set(mark); }
}

#[cfg(any(target_os = "android", test))]
fn mark(install: &str) -> Option<String> {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(format!("jasktv install {}", install.trim()));
    (install.trim().len() >= 8).then(|| hash.iter().take(16).map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn install() -> Option<String> { INSTALL.get().cloned() }

pub(crate) fn client() -> &'static Client {
    CLIENT.get_or_init(|| {
        #[cfg(target_os = "android")]
        {
            android("phone", "")
        }
        #[cfg(not(target_os = "android"))]
        {
            let fallback = match std::env::consts::OS {
                "windows" => "Windows PC",
                "macos" => "Mac",
                "linux" => "Linux PC",
                _ => "Computer",
            };
            (
                "desktop",
                crate::link::hostname()
                    .and_then(|h| clean(&h))
                    .unwrap_or_else(|| fallback.into()),
            )
        }
    })
}

pub(crate) fn clean(name: &str) -> Option<String> {
    let name = name.trim();
    let name = name.strip_prefix("zedTV on ").or_else(|| name.strip_prefix("jaskTV on ")).unwrap_or(name).trim();
    if matches!(name, "" | "this machine" | "Device") {
        return None;
    }
    let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
    (!name.is_empty()).then_some(name)
}

fn tagged(label: &str, id: &str) -> String {
    format!(
        "{label} · {}",
        id.chars().take(4).collect::<String>().to_ascii_uppercase()
    )
}

pub(crate) fn playback_name(name: &str, id: &str) -> String {
    clean(name).unwrap_or_else(|| tagged("Device", id))
}

/// A signed-in Android install can still have the old desktop registration. Prefer what
/// the client says now. A legacy "desktop" with no hostname could be any kind of client.
pub(crate) fn describe(rows: &mut [Value], presence: &HashMap<String, Value>) {
    let mut counts = HashMap::new();
    for d in rows.iter_mut() {
        let id = d["id"].as_str().unwrap_or_default();
        let p = presence.get(id).unwrap_or(&Value::Null);
        let mut kind = p["deviceKind"]
            .as_str()
            .filter(|k| matches!(*k, "tv" | "tablet" | "phone" | "desktop"))
            .or_else(|| d["kind"].as_str())
            .unwrap_or("unknown");
        let name = p["name"]
            .as_str()
            .and_then(clean)
            .or_else(|| d["name"].as_str().and_then(clean));
        let android = p["platform"] == "Android";
        if kind == "desktop" && (android || name.is_none()) {
            kind = "unknown";
        }
        let label =
            name.unwrap_or_else(|| tagged(if android { "Android device" } else { "Device" }, id));
        *counts.entry(label.clone()).or_insert(0) += 1;
        let kind = json!(kind);
        d["kind"] = kind;
        d["name"] = json!(label);
    }
    for d in rows {
        let label = d["name"].as_str().unwrap();
        if counts[label] > 1 {
            d["name"] = json!(tagged(label, d["id"].as_str().unwrap_or_default()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_uses_the_system_name_or_a_readable_fallback() {
        assert_eq!(android("tv", " Living room "), ("tv", "Living room".into()));
        assert_eq!((mark(" "), mark("9774d56d682e549c").map(|m| m.len())), (None, Some(32)));
        assert_eq!(android("tablet", ""), ("tablet", "Android tablet".into()));
        assert_eq!(
            android("phone", "Samsung phone"),
            ("phone", "Samsung phone".into())
        );
        assert_eq!(android("phone", &"a".repeat(70)).1.len(), 60);
    }

    #[test]
    fn presence_corrects_old_registrations_without_merging_identical_names() {
        let mut rows = ["ab12", "cd34", "ef56", "7890"]
            .map(|id| json!({"id":id,"name":"zedTV on this machine","kind":"desktop"}));
        let mut p = HashMap::new();
        for id in ["ab12", "cd34"] {
            p.insert(
                id.into(),
                json!({"name":"Fire TV","deviceKind":"tv","platform":"Android"}),
            );
        }
        p.insert(
            "ef56".into(),
            json!({"name":"zedTV on this machine","deviceKind":"desktop","platform":"Android"}),
        );
        describe(&mut rows, &p);
        assert_eq!(rows[0]["kind"], "tv");
        assert_eq!(rows[0]["name"], "Fire TV · AB12");
        assert_eq!(rows[1]["name"], "Fire TV · CD34");
        assert_eq!(rows[2]["kind"], "unknown");
        assert_eq!(rows[2]["name"], "Android device · EF56");
        assert_eq!(rows[3]["name"], "Device · 7890");
        assert_eq!(
            playback_name("zedTV on this machine", "ef56"),
            "Device · EF56"
        );
        assert_eq!(playback_name("zedTV on OFFICE", "1234"), "OFFICE");
        assert_eq!(
            playback_name("zedTV server on OFFICE", "5678"),
            "zedTV server on OFFICE"
        );
    }
}
