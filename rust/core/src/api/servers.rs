//! GET /api/servers. Keep addresses, access secrets, provider keys and raw errors inside core.
use crate::link::ServerRecord;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufReader, Read};
use std::time::Duration;

pub(super) fn status(core: &crate::Core) -> Value {
    let link = &core.link;
    let records = link.server_records();
    let agent = ureq::AgentBuilder::new().redirects(0)
        .timeout_connect(Duration::from_millis(1500)).timeout(Duration::from_secs(4)).build();
    let mut rows = Vec::new();
    // Bound concurrent probes and never hold the account lock during network I/O.
    for batch in records.chunks(4) {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = batch.iter().map(|s| scope.spawn(|| probe(&agent, s))).collect();
            for job in jobs { rows.push(job.join().unwrap()); }
        });
    }
    // Full servers before helpers, then LAN before public, with a stable order between checks.
    rows.sort_by_key(|(rank, row)| (*rank, row["name"].as_str().unwrap_or_default().to_owned()));
    let mut result = Vec::new();
    // A web client or an explicit JASKTV_SERVER connection is already using this server.
    if !link.in_app() {
        let counts = core.media.as_ref().and_then(|m| counts(&m.library_counts()));
        result.push(summary(&crate::link::device_name(), None, &core.health(true), counts));
    }
    result.extend(rows.into_iter().map(|(_, row)| row));
    Value::Array(result)
}

fn probe(agent: &ureq::Agent, server: &ServerRecord) -> ((bool, bool, bool), Value) {
    let auth = format!("Bearer {}", server.secret);
    for (public, bases) in [(false, &server.near), (true, &server.far)] {
        for base in bases {
            if server.secret.is_empty() { continue; }
            let get = |path: &str| agent.get(&format!("{base}/{path}")).set("Authorization", &auth)
                .call().ok().filter(|r| r.status() == 200);
            let Some(h) = get("health").and_then(|r| serde_json::from_reader::<_, Value>(r.into_reader().take(1 << 20)).ok()) else { continue };
            if h["core"] != true || !h["provider"].is_object() { continue; }
            let library = counts(&h["library"]).or_else(|| {
                // Older servers only expose title counts through the grouped Library cards.
                if server.helper { return None; }
                #[derive(Deserialize)]
                struct Library { owned: Vec<Card> }
                #[derive(Deserialize)]
                struct Card { show: bool }
                let reader = BufReader::new(get("api/library")?.into_reader().take(32 << 20));
                let library: Library = serde_json::from_reader(reader).ok()?;
                let shows = library.owned.iter().filter(|c| c.show).count();
                Some(((library.owned.len() - shows) as u64, shows as u64))
            });
            return ((false, server.helper, public), summary(&server.name, Some(public), &h, library));
        }
    }
    ((true, server.helper, true), json!({ "name": server.name, "reachable": false }))
}

fn counts(library: &Value) -> Option<(u64, u64)> {
    library["films"].as_u64().zip(library["shows"].as_u64())
}

fn summary(name: &str, public: Option<bool>, h: &Value, library: Option<(u64, u64)>) -> Value {
    let lists = h["provider"].as_object().into_iter().flat_map(|m| m.values());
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
