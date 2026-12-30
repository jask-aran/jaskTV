//! Where a copy goes in its folder, and what it is called: `Movies/Title (Year)/Title (Year).mkv` and
//! `Shows/Title/Season 01/Title S01E02.mkv`, as Jellyfin, Plex and jaskTV's own scan read them. A name comes from outside
//! (a playlist, an add-on, another device), so it never leads out of the folder, and nothing there is ever written over.
use super::Item;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) const VIDEO: &[&str] = &["mkv", "mp4", "m4v", "avi", "ts", "m2ts", "webm", "mov"];
pub(super) const WORDS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "idx", "sup"];

/// One part of a path, safe on Windows, Linux and an SD card.
pub(super) fn safe(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control()) {
        // A name may be 255 bytes on Linux; what is added after it (season, year, ".part") needs some of them.
        if out.len() + c.len_utf8() > 160 { break; }
        out.push(c);
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Windows drops a dot at the end, and one at the start hides it on Linux ("..", too).
    let out = out.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if out.is_empty() { return "Untitled".into(); }
    // Windows keeps these for devices, whatever comes after the dot.
    let first = out.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let numbered = |p: &str| first.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()));
    if ["CON", "PRN", "AUX", "NUL"].contains(&first.as_str()) || numbered("COM") || numbered("LPT") { return format!("_{out}"); }
    out
}

/// The folders it goes in, and its name without the ending.
fn filed(i: &Item) -> (Vec<String>, String) {
    let title = safe(&i.title);
    if i.kind == "episode" {
        let mut to = vec!["Shows".to_string(), title.clone()];
        let name = match (i.season, i.episode) {
            (Some(s), Some(e)) => { to.push(format!("Season {:02}", s.max(0))); format!("{title} S{:02}E{:02}", s.max(0), e.max(0)) }
            _ => i.episode_title.as_deref().map_or(title.clone(), |t| format!("{title} - {}", safe(t))),
        };
        return (to, name);
    }
    let name = match i.year { Some(y) => format!("{title} ({y})"), None => title };
    (vec!["Movies".into(), name.clone()], name)
}

/// The place for a copy under `root`, written with "/": one that nothing has, on the disk or in the list (`taken`, in small letters).
pub(super) fn claim(root: &Path, i: &Item, ext: &str, taken: &HashSet<String>) -> String {
    let (folders, name) = filed(i);
    let free = |rel: &String| {
        let p = place(root, rel);
        !taken.contains(&rel.to_lowercase()) && !p.exists() && !part_of(&p).exists()
    };
    (1..1000).map(|n| {
        let name = if n == 1 { name.clone() } else { format!("{name} - {n}") };
        format!("{}/{name}.{ext}", folders.join("/"))
    }).find(free).unwrap_or_else(|| format!("{}/{name} [{}].{ext}", folders.join("/"), i.id))
}

/// `rel` under `root`, and never anywhere else.
pub(super) fn place(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty() && *p != "." && *p != ".." && !p.contains(['\\', ':'])) { p.push(part); }
    p
}

/// The same while it isn't whole: no player or scan takes it for a movie.
pub(super) fn part_of(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// The subtitles beside a movie: those named as it is, and what comes after its name (".en.srt").
pub(super) fn beside(file: &Path) -> Vec<(PathBuf, String)> {
    let (Some(dir), Some(stem)) = (file.parent(), file.file_stem().and_then(|s| s.to_str())) else { return Vec::new() };
    let Ok(all) = std::fs::read_dir(dir) else { return Vec::new() };
    all.flatten().filter_map(|e| {
        let name = e.file_name().into_string().ok()?;
        let rest = name.strip_prefix(stem)?;
        words(rest).then(|| (e.path(), rest.to_string()))
    }).collect()
}

/// Whether this is the end of a subtitle file's name, and only that.
pub(super) fn words(rest: &str) -> bool {
    rest.len() <= 40 && rest.starts_with('.') && !rest.contains("..") && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        && rest.rsplit_once('.').is_some_and(|(_, e)| WORDS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Deletes a copy with its subtitles, and the folders it leaves empty. Not there any more counts as deleted.
pub(super) fn delete(root: &Path, rel: &str) -> std::io::Result<()> {
    if rel.is_empty() { return Ok(()); }
    let file = place(root, rel);
    if file == root { return Ok(()); }
    let gone = |r: std::io::Result<()>| match r { Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e), _ => Ok(()) };
    let words = if file.exists() { beside(&file) } else { Vec::new() };
    gone(std::fs::remove_file(&file))?;
    gone(std::fs::remove_file(part_of(&file)))?;
    for (p, _) in words { let _ = std::fs::remove_file(p); }
    let mut at = file.parent();
    while let Some(dir) = at.filter(|d| *d != root && d.starts_with(root)) {
        // Only an empty one goes.
        if std::fs::remove_dir(dir).is_err() { break; }
        at = dir.parent();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn film(title: &str, year: Option<i32>) -> Item { Item { id: "1".into(), kind: "movie".into(), title: title.into(), year, ..Default::default() } }

    #[test]
    fn a_name_from_outside_stays_in_its_folder() {
        for (name, want) in [("../../etc/passwd", "etcpasswd"), ("..", "Untitled"), ("Mission: Impossible", "Mission Impossible"), ("CON", "_CON"), ("com1.x", "_com1.x"), ("Up.", "Up"), ("  a \n b ", "a b"), ("C:\\x", "Cx")] {
            assert_eq!(safe(name), want, "{name:?}");
        }
        assert!(safe(&"é".repeat(300)).len() <= 160);
        let root = Path::new("/films");
        assert_eq!(place(root, "../../etc/x"), Path::new("/films/etc/x"));
        assert_eq!(place(root, "/abs/x"), Path::new("/films/abs/x"));
    }

    #[test]
    fn it_is_filed_as_a_media_server_reads_it_and_over_nothing() {
        let root = std::env::temp_dir().join(format!("jasktv-filing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let none = HashSet::new();
        let dune = film("Dune", Some(2021));
        assert_eq!(claim(&root, &dune, "mkv", &none), "Movies/Dune (2021)/Dune (2021).mkv");
        let ep = Item { kind: "episode".into(), season: Some(1), episode: Some(2), ..film("The Bear", None) };
        assert_eq!(claim(&root, &ep, "mkv", &none), "Shows/The Bear/Season 01/The Bear S01E02.mkv");
        assert_eq!(claim(&root, &dune, "mkv", &HashSet::from(["movies/dune (2021)/dune (2021).mkv".to_string()])), "Movies/Dune (2021)/Dune (2021) - 2.mkv", "another in the list has it");
        let at = place(&root, "Movies/Dune (2021)/Dune (2021).mkv");
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, b"mine").unwrap();
        assert_eq!(claim(&root, &dune, "mkv", &none), "Movies/Dune (2021)/Dune (2021) - 2.mkv");
        // It goes with its subtitles and its folder; the folder of all of them stays.
        std::fs::write(at.with_file_name("Dune (2021).en.srt"), b"x").unwrap();
        assert_eq!(beside(&at).len(), 1);
        delete(&root, "Movies/Dune (2021)/Dune (2021).mkv").unwrap();
        assert!(!root.join("Movies").exists() && root.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_subtitles_come_with_it() {
        for (rest, want) in [(".en.srt", true), (".srt", true), (".en.forced.ass", true), (".exe", false), ("/../x.srt", false), ("..srt", false), (" - 2.srt", false), ("", false)] {
            assert_eq!(words(rest), want, "{rest:?}");
        }
    }
}
