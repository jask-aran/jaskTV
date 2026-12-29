//! A provider show's episodes, with only what the app reads of them: a provider's answer about one show has some 3 KB an episode
//! once parsed, and dozens of shows are kept at hand.
use super::{episode_name, num, text};
use serde_json::{json, Value};

pub(super) struct Episode {
    pub id: Box<str>,
    pub season: i64,
    pub n: i64,
    pub ext: Box<str>,
    pub name: Box<str>,
    pub plot: Option<Box<str>>,
    pub still: Option<Box<str>>,
    /// In milliseconds.
    pub added: i64,
    /// What the provider says is in the file.
    probe: Option<Box<Probe>>,
}

struct Probe {
    width: i64,
    height: i64,
    video: Value,
    audio: Value,
    channels: Value,
    language: Option<Box<str>>,
    hdr: Option<&'static str>,
    duration: i64,
    bitrate: i64,
}

impl Episode {
    pub fn probe(&self) -> Option<Value> {
        self.probe.as_ref().map(|p| json!({
            "width": p.width, "height": p.height, "video": p.video, "audio": p.audio, "channels": p.channels,
            "languages": p.language.as_ref().map(|l| vec![l]).unwrap_or_default(), "hdr": p.hdr,
            "duration": p.duration, "bitrate": p.bitrate, "metadataOrigin": "provider"
        }))
    }
}

/// The episodes in a provider's answer (`get_series_info`), in its own order.
pub(super) fn read(info: &Value) -> Vec<Episode> {
    let seasons: Vec<(i64, &Value)> = match &info["episodes"] {
        Value::Object(m) => m.iter().map(|(k, v)| (k.parse().unwrap_or(0), v)).collect(),
        Value::Array(a) => a.iter().enumerate().map(|(i, v)| (i as i64 + 1, v)).collect(),
        _ => vec![],
    };
    let mut out = Vec::new();
    for (season, list) in seasons {
        for e in list.as_array().into_iter().flatten() {
            let id = text(&e["id"]);
            if id.is_empty() {
                continue;
            }
            let info = &e["info"];
            let (video, audio) = (&info["video"], &info["audio"]);
            let (width, height) = (num(&video["width"]), num(&video["height"]));
            // Xtream series info often includes stream metadata from the provider's own probe.
            // Preserve its provenance; a successful local probe takes priority.
            let probe = (width > 0 && height > 0).then(|| Box::new(Probe {
                width,
                height,
                video: video["codec_name"].clone(),
                audio: audio["codec_name"].clone(),
                channels: audio["channels"].clone(),
                language: audio["tags"]["language"].as_str().map(Into::into),
                hdr: match video["color_transfer"].as_str() { Some("smpte2084") => Some("HDR10"), Some("arib-std-b67") => Some("HLG"), _ => None },
                duration: num(&info["duration_secs"]),
                bitrate: num(&info["bitrate"]) * 1000,
            }));
            let added = num(&e["added"]);
            out.push(Episode {
                season: Some(num(&e["season"])).filter(|s| *s > 0).unwrap_or(season),
                n: num(&e["episode_num"]),
                ext: Some(text(&e["container_extension"])).filter(|x| !x.is_empty()).unwrap_or_else(|| "mkv".into()).into(),
                name: episode_name(&text(&e["title"])).into(),
                plot: info["plot"].as_str().filter(|p| !p.is_empty()).map(Into::into),
                still: info["movie_image"].as_str().filter(|p| p.starts_with("http")).map(Into::into),
                added: if added > 0 && added < 1_000_000_000_000 { added * 1000 } else { added },
                probe,
                id: id.into(),
            });
        }
    }
    out.shrink_to_fit();
    out
}

#[test]
fn an_answer_is_read_whether_its_seasons_are_named_or_only_in_order() {
    let e = |id: Value, more: Value| {
        let mut e = json!({ "id": id, "episode_num": "2", "title": "Show - S01E02 - Pilot", "added": "1700000000" });
        e.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        e
    };
    let named = read(&json!({ "episodes": { "3": [e(json!(7), json!({ "container_extension": "mp4", "info": { "plot": "", "movie_image": "http://a/b.jpg", "bitrate": 5,
        "video": { "width": 1920, "height": 1080, "codec_name": "hevc", "color_transfer": "smpte2084" }, "audio": { "channels": 6, "tags": { "language": "eng" } } } })), e(json!(""), json!({}))] } }));
    assert_eq!(named.len(), 1, "one without an id can't be played");
    let one = &named[0];
    assert_eq!((&*one.id, one.season, one.n, &*one.ext, one.plot.as_deref(), one.still.as_deref(), one.added), ("7", 3, 2, "mp4", None, Some("http://a/b.jpg"), 1_700_000_000_000));
    assert_eq!(one.probe(), Some(json!({ "width": 1920, "height": 1080, "video": "hevc", "audio": null, "channels": 6, "languages": ["eng"], "hdr": "HDR10",
        "duration": 0, "bitrate": 5000, "metadataOrigin": "provider" })));
    let listed = read(&json!({ "episodes": [[], [e(json!("8"), json!({ "season": 0 }))]] }));
    assert_eq!((listed[0].season, &*listed[0].ext, listed[0].probe()), (2, "mkv", None));
    assert!(read(&json!({})).is_empty());
}
