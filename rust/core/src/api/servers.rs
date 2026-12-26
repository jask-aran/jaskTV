//! GET /api/servers. Keep addresses, access secrets, provider keys and raw errors inside core.
use crate::link::ServerRecord;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufReader, Read};
use std::time::Duration;

pub(super) fn status(core: &crate::Core) -> Value {
    let link = &core.link;
    let records = link.server_records();
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_millis(1500))
        .timeout(Duration::from_secs(4))
        .build();
    let mut rows = Vec::new();
    // Bound concurrent probes and never hold the account lock during network I/O.
    for batch in records.chunks(4) {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = batch
                .iter()
                .map(|s| scope.spawn(|| probe(&agent, s)))
                .collect();
            for job in jobs {
                rows.push(job.join().unwrap());
            }
        });
    }
    // Full servers before helpers, then LAN before public, with a stable order between checks.
    rows.sort_by_key(|(rank, row)| (*rank, row["name"].as_str().unwrap_or_default().to_owned()));
    let mut result = Vec::new();
    // A web client or an explicit JASKTV_SERVER connection is already using this server.
    if !link.in_app() {
        let counts = core
            .media
            .as_ref()
            .and_then(|m| counts(&m.library_counts()));
        result.push(summary(
            &crate::link::device_name(),
            None,
            &core.health(true),
            counts,
        ));
    }
    result.extend(rows.into_iter().map(|(_, row)| row));
    // Tailnet peers, for finding a server over the internet without an account: whoever answers
    // /health on 7000 is a jaskTV server. No secret is held for these (the row is display-only;
    // connecting still takes its address + secret in Settings), and roster servers are skipped.
    let known: Vec<String> = records
        .iter()
        .flat_map(|r| r.near.iter().chain(r.far.iter()))
        .cloned()
        .collect();
    let candidates: Vec<String> = tailnet_candidates()
        .into_iter()
        .filter(|ip| !known.iter().any(|b| b.contains(ip.as_str())))
        .collect();
    for batch in candidates.chunks(4) {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = batch
                .iter()
                .map(|ip| scope.spawn(|| probe_tailnet(&agent, ip)))
                .collect();
            for job in jobs {
                if let Some(row) = job.join().ok().flatten() {
                    result.push(row);
                }
            }
        });
    }
    Value::Array(result)
}

/// Online tailnet peers' IPv4 addresses (excluding our own), from `tailscale status`, cached a
/// minute: /api/servers is polled every 30s by clients, and the CLI call shouldn't ride along.
/// Empty when Tailscale isn't installed or isn't logged in — discovery then stays LAN-only.
fn tailnet_candidates() -> Vec<String> {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<String>)>> =
        std::sync::Mutex::new(None);
    if let Ok(c) = CACHE.lock() {
        if let Some((at, v)) = &*c {
            if at.elapsed() < Duration::from_secs(60) {
                return v.clone();
            }
        }
    }
    let mut ips: Vec<String> = Vec::new();
    let mut ts_cmd = std::process::Command::new("tailscale");
    ts_cmd.args(["status", "--json"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        ts_cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash from this GUI app
    }
    if let Ok(out) = ts_cmd.output() {
        if out.status.success() {
            if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                let own: Vec<String> = v["Self"]["TailscaleIPs"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(peers) = v["Peer"].as_object() {
                    for peer in peers.values() {
                        if peer["Online"].as_bool() != Some(true) {
                            continue;
                        }
                        if let Some(ip) = peer["TailscaleIPs"].as_array().and_then(|a| {
                            a.iter()
                                .filter_map(serde_json::Value::as_str)
                                .find(|s| s.parse::<std::net::Ipv4Addr>().is_ok())
                        }) {
                            if !own.iter().any(|o| o == ip) && !ips.iter().any(|o| o == ip) {
                                ips.push(ip.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    if let Ok(mut c) = CACHE.lock() {
        *c = Some((std::time::Instant::now(), ips.clone()));
    }
    ips
}

/// Is whoever answers on this tailnet address a jaskTV server? (Unauthorised /health: name and
/// version only, never library contents.)
fn probe_tailnet(agent: &ureq::Agent, ip: &str) -> Option<Value> {
    let h = agent
        .get(&format!("http://{ip}:7000/health"))
        .call()
        .ok()
        .filter(|r| r.status() == 200)
        .and_then(|r| serde_json::from_reader::<_, Value>(r.into_reader().take(1 << 20)).ok())?;
    if h["core"] != true {
        return None;
    }
    Some(summary(
        h["name"].as_str().unwrap_or("jaskTV Server"),
        Some(true),
        &h,
        None,
    ))
}

fn probe(agent: &ureq::Agent, server: &ServerRecord) -> ((bool, bool, bool), Value) {
    let auth = format!("Bearer {}", server.secret);
    let mut refused = false;
    for (public, bases) in [(false, &server.near), (true, &server.far)] {
        for base in bases {
            if server.secret.is_empty() {
                continue;
            }
            let get = |path: &str| {
                agent
                    .get(&format!("{base}/{path}"))
                    .set("Authorization", &auth)
                    .call()
                    .ok()
                    .filter(|r| r.status() == 200)
            };
            let Some(h) = get("health").and_then(|r| {
                serde_json::from_reader::<_, Value>(r.into_reader().take(1 << 20)).ok()
            }) else {
                continue;
            };
            if h["core"] == true && !h["provider"].is_object() {
                // It says only its name: this secret isn't its secret any more.
                refused = true;
            }
            if h["core"] != true || !h["provider"].is_object() {
                continue;
            }
            let library = counts(&h["library"]).or_else(|| {
                // Older servers only expose title counts through the grouped Library cards.
                if server.helper {
                    return None;
                }
                #[derive(Deserialize)]
                struct Library {
                    owned: Vec<Card>,
                }
                #[derive(Deserialize)]
                struct Card {
                    show: bool,
                }
                let reader = BufReader::new(get("api/library")?.into_reader().take(32 << 20));
                let library: Library = serde_json::from_reader(reader).ok()?;
                let shows = library.owned.iter().filter(|c| c.show).count();
                Some(((library.owned.len() - shows) as u64, shows as u64))
            });
            refused_since(&server.name, false);
            return (
                (false, server.helper, public),
                summary(&server.name, Some(public), &h, library),
            );
        }
    }
    (
        (true, server.helper, true),
        json!({ "name": server.name, "reachable": false, "refused": refused_since(&server.name, refused) }),
    )
}

/// Since when `name` has turned this device's secret down (unix ms). None: it doesn't, or can't be reached.
fn refused_since(name: &str, refused: bool) -> Option<i64> {
    static SINCE: std::sync::Mutex<Vec<(String, i64)>> = std::sync::Mutex::new(Vec::new());
    let mut all = SINCE.lock().unwrap();
    if !refused {
        all.retain(|(n, _)| n != name);
        return None;
    }
    if let Some((_, at)) = all.iter().find(|(n, _)| n == name) {
        return Some(*at);
    }
    let now = crate::link::now_ms();
    all.push((name.to_string(), now));
    Some(now)
}

fn counts(library: &Value) -> Option<(u64, u64)> {
    library["films"].as_u64().zip(library["shows"].as_u64())
}

fn summary(name: &str, public: Option<bool>, h: &Value, library: Option<(u64, u64)>) -> Value {
    let lists = h["provider"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values());
    let failed = lists.clone().filter(|v| !v["last_error"].is_null()).count();
    json!({
        "name": name, "reachable": true, "public": public,
        "library": library, "lists": lists.count(), "failed": failed,
        "prowlarr": h["prowlarr"].as_bool(), "torrserver": h["torrserver"].as_bool(),
        "matching": {
            "film_summary": h["matching"]["film_summary"].as_str().unwrap_or_default(),
            "show_summary": h["matching"]["show_summary"].as_str().unwrap_or_default()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_that_turns_this_devices_secret_down_says_so() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        std::thread::spawn(move || {
            for r in server.incoming_requests() {
                let known = r.headers().iter().any(|h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer good");
                // As core's /health does it: without the secret only what it is.
                let body = if known { json!({ "core": true, "name": "PC", "provider": {}, "library": { "films": 1, "shows": 2 } }) } else { json!({ "core": true, "name": "PC" }) };
                let _ = r.respond(tiny_http::Response::from_string(body.to_string()));
            }
        });
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(4)).build();
        let ask = |secret: &str, base: &str| probe(&agent, &ServerRecord { name: "Test PC".into(), helper: false, secret: secret.into(), near: vec![base.into()], far: vec![] }).1;
        assert_eq!(ask("good", &base)["reachable"], true);
        let first = ask("old", &base);
        assert!(first["reachable"] == false && first["refused"].as_i64().is_some_and(|t| t > 0));
        assert_eq!(ask("old", &base)["refused"], first["refused"], "since the first time");
        assert_eq!(ask("good", &base)["reachable"], true);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let hangs_up = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || l.incoming().for_each(drop));
        assert!(ask("old", &hangs_up)["refused"].is_null(), "out of reach is something else");
    }
}
