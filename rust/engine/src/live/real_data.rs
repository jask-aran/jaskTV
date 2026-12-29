//! Local only (`cargo test -- --ignored --nocapture`): the whole chain over a real provider list kept outside the
//! repository, in `.local/`.

use super::{channels, classify, events, find, identity, schedule};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Instant;

fn read(path: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../../.local/{path}", env!("CARGO_MANIFEST_DIR"))).expect(path)
}
fn json(path: &str) -> Vec<Value> {
    serde_json::from_slice(&read(path)).expect(path)
}

#[test]
#[ignore = "needs the private samples in .local/"]
fn finds_what_is_on() {
    let s = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    let categories: BTreeMap<String, String> =
        json("get_live_categories.json").iter().map(|c| (s(&c["category_id"]), s(&c["category_name"]))).collect();
    let rows: Vec<channels::Row> = json("get_live_streams.json")
        .iter()
        .map(|v| channels::Row {
            id: s(&v["stream_id"]),
            name: s(&v["name"]),
            category: categories.get(&s(&v["category_id"])).cloned().unwrap_or_default(),
            guides: v["epg_channel_id"].as_str().filter(|g| !g.is_empty()).map(str::to_string).into_iter().collect(),
            logo: v["stream_icon"].as_str().map(str::to_string),
            archive_days: 0,
        })
        .collect();
    let t = Instant::now();
    let ids = identity::trim(&read("sports-samples/iptvorg-channels.json")[..], &b"[]"[..]).unwrap();
    let ids = identity::Identities::new(ids);
    println!("identities {:?}", t.elapsed());
    let t = Instant::now();
    let all = channels::build(&rows, &ids);
    println!("{} streams in {:?}: {} channels ({} known), {} loops, {} radio, {} slots", rows.len(), t.elapsed(), all.channels.len(),
        all.channels.iter().filter(|c| c.identity.is_some()).count(), all.loops.len(), all.radio.len(), all.slots.len());
    let mut genres: BTreeMap<String, usize> = BTreeMap::new();
    for c in all.channels.iter().filter(|c| ["AU", "US", "GB", "IN"].contains(&&*c.region)) {
        *genres.entry(format!("{:?}", c.genre)).or_default() += 1;
    }
    println!("AU/US/GB/IN {genres:?}");
    println!("AU news {:?}", all.channels.iter().filter(|c| &*c.region == "AU" && c.genre == classify::Genre::News).map(|c| &c.name).collect::<Vec<_>>());

    let now = events::utc("2026-11-17T18:00:00Z").unwrap();
    let sample = |key: &str, file: &str| schedule::parse(events::sport_by_key(key).unwrap(), &read(&format!("sports-samples/{file}")), now).unwrap();
    let mut fixtures = sample("nba", "espn_basketball_nba.json");
    fixtures.extend(sample("nhl", "espn_hockey_nhl.json").into_iter().take(4));
    fixtures.extend(sample("ncaab", "espn_basketball_mens-college-basketball.json").into_iter().take(4));
    fixtures.extend(sample("cricket", "espn_cricket2.json").into_iter().filter(|e| e.start > now - events::DAY));
    fixtures.extend(sample("motogp", "motogp_2026.json").into_iter().filter(|e| e.start > now && e.start < now + 7 * events::DAY));
    fixtures.extend(sample("nascar", "espn_racing_nascar.json"));
    let regions: Vec<String> = ["AU", "US", "GB", "IN"].map(String::from).into();
    let follow: Vec<String> = ["nba", "nhl", "cricket", "f1", "motogp"].map(String::from).into();
    let t = Instant::now();
    let finder = find::Finder::new(&all, |_| None, |_, _| None, &regions, now, &mut find::Titles::default());
    let found = finder.listings(&fixtures, &follow);
    println!("{} events, {} listings in {:?}", fixtures.len(), found.len(), t.elapsed());
    for l in &found {
        println!("{:?} on={} over={} | {} | {:?}", l.sport, l.on, l.finished, l.title, l.event.as_ref().map(|e| &e.broadcasters));
        for w in &l.ways {
            println!("      {:?} {:?} | {} | {} | {}", w.when, w.evidence, w.title, w.region, w.copies.len());
        }
    }
    for s in ["f1", "cricket", "nba"] {
        println!("{s}: {:?}", finder.sport_channels(s).iter().take(20).map(|c| format!("{}/{}", c.name, c.region)).collect::<Vec<_>>());
    }
    assert!(all.channels.iter().map(|c| c.copies.len()).sum::<usize>() > 10_000);
    assert!(found.iter().any(|l| l.sport.as_deref() == Some("nba") && l.ways.iter().any(|w| w.evidence == find::Evidence::Slot)));
}
