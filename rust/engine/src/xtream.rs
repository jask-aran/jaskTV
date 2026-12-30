//! Reading an Xtream provider's film and series lists the way the app's `XtreamApi.streamRows` does: each element's
//! fields as strings (numbers and booleans as written; an array's first non-blank string; "" and "null" are none),
//! non-objects skipped, read as a stream so a 77 MB list never sits in memory as a tree.

use crate::matching::{whole_int, whole_long};
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct VodRow { pub stream_id: String, pub name: String, pub year: Option<i32>, pub tmdb_id: Option<String>, pub added_millis: i64 }

#[derive(Debug, Clone)]
pub struct SeriesRow { pub series_id: String, pub name: String, pub year: Option<i32>, pub tmdb_id: Option<String>, pub added_millis: i64 }

/// The app's `readField`.
fn field(v: Value) -> Option<String> {
    match v {
        Value::String(s) => (!s.is_empty() && s != "null").then_some(s),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(items) => items.into_iter().find_map(|i| match i {
            Value::String(s) if !s.trim().is_empty() && s != "null" => Some(s),
            _ => None,
        }),
        _ => None,
    }
}

/// Stops [each_object] as soon as a lookup has its one row, without reading the rest of the list.
const STOP: &str = "\u{1}lookup found";

/// Calls [each] with the wanted fields of every object in a JSON array (by key; the last duplicate wins);
/// `each` returns false to stop after the row it wanted. The stop is flagged apart from a real parse error because
/// serde_json adds a line and column to the error's text.
fn each_object<R: std::io::Read>(reader: R, keys: &'static [&'static str], mut each: impl FnMut(Vec<Option<String>>) -> bool) -> Result<(), String> {
    struct Rows<'a, F> { keys: &'static [&'static str], each: &'a mut F, stopped: &'a mut bool }
    struct Row { keys: &'static [&'static str] }
    impl<'de> Visitor<'de> for Row {
        type Value = Option<Vec<Option<String>>>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("an element") }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut row = vec![None; self.keys.len()];
            while let Some(k) = map.next_key::<String>()? {
                match self.keys.iter().position(|w| *w == k) {
                    Some(i) => row[i] = field(map.next_value::<Value>()?),
                    None => { map.next_value::<IgnoredAny>()?; }
                }
            }
            Ok(Some(row))
        }
        // Anything that isn't an object is skipped, as the app does.
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> { while seq.next_element::<IgnoredAny>()?.is_some() {} Ok(None) }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> { Ok(None) }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> { Ok(None) }
        fn visit_unit<E>(self) -> Result<Self::Value, E> { Ok(None) }
    }
    impl<'de> serde::de::DeserializeSeed<'de> for Row {
        type Value = Option<Vec<Option<String>>>;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> { d.deserialize_any(self) }
    }
    impl<'de, F: FnMut(Vec<Option<String>>) -> bool> Visitor<'de> for Rows<'_, F> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("a JSON array") }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            while let Some(row) = seq.next_element_seed(Row { keys: self.keys })? {
                if let Some(r) = row {
                    if !(self.each)(r) {
                        *self.stopped = true;
                        return Err(<A::Error as serde::de::Error>::custom(STOP));
                    }
                }
            }
            Ok(())
        }
    }
    let mut de = serde_json::Deserializer::from_reader(std::io::BufReader::with_capacity(1 << 16, reader));
    let mut stopped = false;
    let outcome = {
        let rows = Rows { keys, each: &mut each, stopped: &mut stopped };
        de.deserialize_seq(rows)
    };
    match outcome {
        Ok(()) => Ok(()),
        Err(_) if stopped => Ok(()),
        Err(e) => Err(format!("not a readable list: {e}")),
    }
}

/// A cached `get_vod_streams`, as the app's `movieFrom` reads it (only the fields matching uses).
pub fn vod_rows<R: std::io::Read>(reader: R) -> Result<Vec<VodRow>, String> {
    const KEYS: &[&str] = &["stream_id", "name", "year", "added", "tmdb_id", "tmdb"];
    let mut out = Vec::new();
    each_object(reader, KEYS, |mut r| {
        let (Some(stream_id), Some(name)) = (r[0].take(), r[1].take()) else { return true };
        out.push(VodRow { stream_id, name, year: whole_int(r[2].as_deref()), added_millis: whole_long(r[3].as_deref()).map(|s| s * 1000).unwrap_or(0),
            tmdb_id: r[4].take().or(r[5].take()) });
        true
    })?;
    Ok(out)
}

/// A cached `get_series`, as the app's `seriesFrom` reads it.
pub fn series_rows<R: std::io::Read>(reader: R) -> Result<Vec<SeriesRow>, String> {
    const KEYS: &[&str] = &["series_id", "name", "year", "releaseDate", "last_modified", "tmdb_id", "tmdb"];
    let mut out = Vec::new();
    each_object(reader, KEYS, |mut r| {
        let (Some(series_id), Some(name)) = (r[0].take(), r[1].take()) else { return true };
        let year = whole_int(r[2].as_deref()).or_else(|| r[3].as_deref().and_then(|d| d.chars().take(4).collect::<String>().parse().ok()));
        out.push(SeriesRow { series_id, name, year, added_millis: whole_long(r[4].as_deref()).map(|s| s * 1000).unwrap_or(0),
            tmdb_id: r[5].take().or(r[6].take()) });
        true
    })?;
    Ok(out)
}

/// One film's provider TMDB hint from a cached `get_vod_streams`, read only until its row is found.
pub fn lookup_vod_tmdb<R: std::io::Read>(reader: R, stream_id: &str) -> Result<Option<String>, String> {
    const KEYS: &[&str] = &["stream_id", "name", "tmdb_id", "tmdb"];
    let mut found = None;
    each_object(reader, KEYS, |mut r| {
        if r[0].as_deref() != Some(stream_id) || r[1].is_none() { return true; }
        found = r[2].take().or(r[3].take());
        false
    })?;
    Ok(found)
}

/// One series' provider TMDB hint from a cached `get_series`, read only until its row is found.
pub fn lookup_series_tmdb<R: std::io::Read>(reader: R, series_id: &str) -> Result<Option<String>, String> {
    const KEYS: &[&str] = &["series_id", "name", "tmdb_id", "tmdb"];
    let mut found = None;
    each_object(reader, KEYS, |mut r| {
        if r[0].as_deref() != Some(series_id) || r[1].is_none() { return true; }
        found = r[2].take().or(r[3].take());
        false
    })?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct Counted<'a> { data: &'a [u8], at: usize, read: Arc<AtomicUsize> }

    impl Read for Counted<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let left = &self.data[self.at..];
            let n = left.len().min(buf.len());
            buf[..n].copy_from_slice(&left[..n]);
            self.at += n;
            self.read.fetch_add(n, Ordering::Relaxed);
            Ok(n)
        }
    }

    fn large_list(id_key: &str, id: &str) -> String {
        let mut text = format!("[{{\"{id_key}\":\"{id}\",\"name\":\"First\",\"tmdb_id\":\"11\"}}");
        for i in 0..4_000 {
            text.push_str(&format!(",{{\"{id_key}\":\"{}\",\"name\":\"Other {i}\",\"tmdb_id\":\"{}\"}}", 1_000 + i, 500_000 + i));
        }
        text.push(']');
        text
    }

    #[test]
    fn a_provider_hint_lookup_stops_at_the_row_and_keeps_the_list_semantics() {
        let data = large_list("stream_id", "7");
        let read = Arc::new(AtomicUsize::new(0));
        let got = lookup_vod_tmdb(Counted { data: data.as_bytes(), at: 0, read: read.clone() }, "7").unwrap();
        assert_eq!(got.as_deref(), Some("11"));
        let bytes = read.load(Ordering::Relaxed);
        assert!(bytes > 0 && bytes < data.len() / 2, "looked up one film after reading {bytes} of {} bytes", data.len());
        let data = large_list("series_id", "88");
        let read = Arc::new(AtomicUsize::new(0));
        let got = lookup_series_tmdb(Counted { data: data.as_bytes(), at: 0, read: read.clone() }, "88").unwrap();
        assert_eq!(got.as_deref(), Some("11"));
        let bytes = read.load(Ordering::Relaxed);
        assert!(bytes > 0 && bytes < data.len() / 2, "looked up one series after reading {bytes} of {} bytes", data.len());
    }

    #[test]
    fn a_provider_hint_lookup_skips_rows_without_a_name_and_falls_back_to_tmdb() {
        let data = br#"[{"stream_id":"1","name":"No hint"},{"stream_id":"2","name":"Fallback","tmdb":77},{"stream_id":"3","name":"","tmdb_id":"99"},{"stream_id":"4","tmdb_id":"44"}]"#;
        assert_eq!(lookup_vod_tmdb(&data[..], "1").unwrap(), None);
        assert_eq!(lookup_vod_tmdb(&data[..], "2").unwrap().as_deref(), Some("77"));
        assert_eq!(lookup_vod_tmdb(&data[..], "3").unwrap(), None);
        assert_eq!(lookup_vod_tmdb(&data[..], "4").unwrap(), None);
        assert_eq!(lookup_vod_tmdb(&data[..], "5").unwrap(), None);
        let series = br#"[{"series_id":"8","name":"Show","tmdb":31},{"series_id":9,"name":"Numeric","tmdb_id":"32"}]"#;
        assert_eq!(lookup_series_tmdb(&series[..], "8").unwrap().as_deref(), Some("31"));
        assert_eq!(lookup_series_tmdb(&series[..], "9").unwrap().as_deref(), Some("32"));
    }
}
