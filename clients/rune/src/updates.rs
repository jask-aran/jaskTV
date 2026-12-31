//! Newer versions of the app, from the project's releases on GitHub: looked for a little after the start and every six hours,
//! fetched and put in place only when asked (Settings, About). A version follows one of two channels: Release has the ones
//! meant for everybody, Dev those and the ones before them ("1.1.0-dev.2"). All are signed with one key, so either replaces
//! the other. GitHub is told nothing but the name of the app.
//!
//! An account can have a third, Canary: builds of its owner's own computer (tools/canary.sh). Where that is and what its list
//! is signed with are in the account's settings, so nobody else sees the channel.
//!
//! Windows: the files change places under the running app, which starts again. A Mac and Linux: the same with the whole app. Android:
//! its own installer asks, and takes nothing signed with another key (Updates.kt).

use crate::State;

const FROM: &str = "https://api.github.com/repos/jask-aran/jaskTV/releases?per_page=30";
/// The file for this device in a release. Android's two are one app, for a phone and a TV alike, and differ in the processor. Releases of the app before this one have none of these.
const FILE: Option<&str> = if cfg!(all(target_os = "android", target_arch = "aarch64")) { Some("zedTV-android-64bit.apk") }
    else if cfg!(all(target_os = "android", target_arch = "arm")) { Some("zedTV-android-32bit.apk") }
    else if cfg!(windows) { Some("zedTV-windows.zip") } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) { Some("zedTV-mac.zip") }
    else if cfg!(all(target_os = "linux", target_arch = "x86_64", feature = "mpv")) { Some("zedTV-linux.AppImage") } else { None };

/// The file for this copy of the app: on Linux the one it was installed from.
fn file() -> Option<&'static str> { if packaged() { Some("zedTV-linux.deb") } else { FILE } }

/// Whether Linux installed it from a package (tools/rune-linux.sh), and puts the next one in place as well.
pub(crate) fn packaged() -> bool {
    #[cfg(all(target_os = "linux", feature = "mpv"))]
    { std::env::current_exe().is_ok_and(|e| e.starts_with("/opt/zedTV")) }
    #[cfg(not(all(target_os = "linux", feature = "mpv")))]
    { false }
}
pub const HERE: &str = env!("CARGO_PKG_VERSION");
/// When a canary build was made, as 202612311730. None: this isn't one.
const CANARY: Option<&str> = option_env!("JASKTV_CANARY");

/// This version, as people read it.
pub fn here() -> String { CANARY.map_or_else(|| HERE.into(), |n| canary_name(n)) }

/// "Canary 31.12. 17:30" for 202612311730.
fn canary_name(stamp: &str) -> String {
    let at = |r: std::ops::Range<usize>| stamp.get(r).unwrap_or("");
    format!("Canary {}-{}-{} {}:{}", at(0..4), at(4..6), at(6..8), at(8..10), at(10..12))
}

/// Where the account's canary builds are.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub struct Canary { pub from: Vec<String>, key: String }

/// The newest canary build for `file` in a list signed with the account's key, when it is newer than this one. Its file is
/// only had from where the list came from.
#[cfg(any(test, not(target_arch = "wasm32")))]
fn pick_canary(list: &[u8], signed: &str, key: &str, base: &str, file: &str, here: Option<&str>) -> Result<Option<Newer>, String> {
    if !signed_with(key.as_bytes(), list, signed.trim()) { return Err("the canary list isn't signed by this account".into()); }
    let v: serde_json::Value = serde_json::from_slice(list).map_err(|e| e.to_string())?;
    // Each file has a time of its own: not every device's is built each time.
    let Some(f) = v["files"].as_array().and_then(|a| a.iter().find(|f| f["name"] == file)) else { return Ok(None) };
    let stamp = f["build"].as_str().filter(|b| b.len() == 12 && b.bytes().all(|c| c.is_ascii_digit())).ok_or("a canary file without a time")?;
    if here.is_some_and(|h| stamp <= h) { return Ok(None); }
    let (Some(size), Some(sha256)) = (f["size"].as_u64(), f["sha256"].as_str()) else { return Err("a canary file without its sum".into()) };
    Ok(Some(Newer { version: canary_name(stamp), url: format!("{}/{stamp}/{file}", base.trim_end_matches('/')), size, sha256: sha256.to_lowercase() }))
}

/// HMAC-SHA256, compared in constant time.
#[cfg(any(test, not(target_arch = "wasm32")))]
fn signed_with(key: &[u8], what: &[u8], hex: &str) -> bool {
    use sha2::{Digest, Sha256};
    if key.len() < 32 || hex.len() != 64 { return false; }
    let mut block = [0u8; 64];
    if key.len() > 64 { block[..32].copy_from_slice(&Sha256::digest(key)); } else { block[..key.len()].copy_from_slice(key); }
    let inner = Sha256::new().chain_update(block.map(|b| b ^ 0x36)).chain_update(what).finalize();
    let sum = Sha256::new().chain_update(block.map(|b| b ^ 0x5c)).chain_update(inner).finalize();
    let said: String = sum.iter().map(|b| format!("{b:02x}")).collect();
    said.bytes().zip(hex.to_ascii_lowercase().bytes()).fold(0, |a, (x, y)| a | (x ^ y)) == 0
}

#[derive(Clone, Debug, PartialEq)]
pub struct Newer { pub version: String, url: String, size: u64, sha256: String }

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Step {
    #[default]
    Unknown,
    Asking,
    /// This is the newest of its channel.
    Newest,
    /// GitHub didn't answer as it should.
    NoAnswer,
    Found(Newer),
    /// How much of it is here, of a hundred.
    Getting(Newer, u8),
    /// It's with Android's installer, or the app is about to start again.
    Placing(Newer),
    Failed(Newer, String),
}

#[derive(Default)]
pub struct Updates {
    pub step: Step,
    /// The account's own canary builds, where it has them.
    pub canary: Option<Canary>,
    /// When GitHub is asked next, by the app's clock.
    next: Option<f64>,
}

impl Updates {
    pub fn offered() -> bool { FILE.is_some() && !cfg!(feature = "demo") }
    /// The version there is to change to.
    pub fn newer(&self) -> Option<&Newer> { match &self.step { Step::Found(n) | Step::Getting(n, _) | Step::Placing(n) | Step::Failed(n, _) => Some(n), _ => None } }
}

/// "1.2.0-dev.3" as numbers that sort: a version comes after every dev one of its own.
fn order(v: &str) -> Option<(u32, u32, u32, u32)> {
    let (v, dev) = match v.strip_prefix('v').unwrap_or(v).split_once("-dev.") { Some((v, d)) => (v, d.parse().ok()?), None => (v.strip_prefix('v').unwrap_or(v), u32::MAX) };
    let mut p = v.split('.').map(|n| n.parse::<u32>().ok());
    let r = (p.next()??, p.next()??, p.next()??, dev);
    p.next().is_none().then_some(r)
}

/// The newest of `releases` for `file` that is newer than `here`, on the channel.
fn pick(releases: &serde_json::Value, file: &str, here: &str, dev: bool) -> Option<Newer> {
    let here = order(here)?;
    releases.as_array()?.iter().filter(|r| r["draft"] != true).filter_map(|r| {
        let version = r["tag_name"].as_str()?.trim_start_matches('v').to_string();
        let at = order(&version)?;
        if at <= here || !dev && (r["prerelease"] == true || at.3 != u32::MAX) { return None; }
        let f = r["assets"].as_array()?.iter().find(|a| a["name"] == file)?;
        let sha256 = f["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase();
        let url = f["browser_download_url"].as_str().filter(|u| u.starts_with("https://github.com/jask-aran/jaskTV/releases/download/"))?.to_string();
        Some((at, Newer { version, url, size: f["size"].as_u64()?, sha256 }))
    }).max_by_key(|(at, _)| *at).map(|(_, n)| n)
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};

    fn agent(whole: std::time::Duration) -> ureq::Agent {
        // Set already where the app runs its own core (net.rs); a second time does nothing.
        let _ = rustls::crypto::ring::default_provider().install_default();
        ureq::Agent::config_builder().timeout_global(Some(whole)).timeout_connect(Some(std::time::Duration::from_secs(15))).user_agent("zedTV").build().into()
    }

    pub(super) fn ask(dev: bool) -> Result<Option<Newer>, String> {
        Ok(pick(&releases()?, file().unwrap_or_default(), HERE, dev))
    }

    /// The account's own newest build, at the first of its addresses that answers.
    pub(super) fn ask_canary(n: &Canary) -> Result<Option<Newer>, String> {
        let mut why = "no address for the canary builds".to_string();
        for base in n.from.iter().filter(|b| b.starts_with("http://") || b.starts_with("https://")) {
            let get = |name: &str| -> Result<Vec<u8>, String> {
                let mut r = ureq::Agent::new_with_config(ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(20))).timeout_connect(Some(std::time::Duration::from_secs(3))).user_agent("zedTV").build())
                    .get(&format!("{}/{name}", base.trim_end_matches('/'))).call().map_err(|_| "the computer with the canary builds doesn't answer".to_string())?;
                r.body_mut().with_config().limit(1 << 20).read_to_vec().map_err(|e| e.to_string())
            };
            match get("canary.json").and_then(|list| Ok((list, get("canary.sig")?))) {
                Ok((list, sig)) => return pick_canary(&list, &String::from_utf8_lossy(&sig), &n.key, base, file().unwrap_or_default(), CANARY),
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    pub(super) fn releases() -> Result<serde_json::Value, String> {
        let mut r = agent(std::time::Duration::from_secs(30)).get(FROM).header("Accept", "application/vnd.github+json").call().map_err(|e| e.to_string())?;
        let t = r.body_mut().with_config().limit(8 << 20).read_to_string().map_err(|e| e.to_string())?;
        serde_json::from_str(&t).map_err(|e| e.to_string())
    }

    /// Fetches it to a file of the app's own, checked against what GitHub says it is.
    pub(super) fn fetch(n: &Newer, mut far: impl FnMut(u8)) -> Result<PathBuf, String> {
        use sha2::Digest;
        let dir = crate::prefs::Prefs::path().and_then(|p| Some(p.parent()?.join("update"))).ok_or(crate::t!("There’s nowhere to keep it."))?;
        let _ = std::fs::remove_dir_all(&dir);
        let bad = |e: std::io::Error| if e.kind() == std::io::ErrorKind::StorageFull { crate::t!("There isn’t enough room for it.").to_string() } else { crate::tf!("updates.saveFailed", "error" => e) };
        std::fs::create_dir_all(&dir).map_err(bad)?;
        let path = dir.join(n.url.rsplit('/').next().unwrap_or_default());
        let lost = crate::t!("The download stopped. Try again.");
        let mut r = agent(std::time::Duration::from_secs(3600)).get(&n.url).call().map_err(|_| lost)?;
        let (mut from, mut to) = (r.body_mut().as_reader(), std::fs::File::create(&path).map_err(bad)?);
        let (mut sum, mut buf, mut done, mut said) = (sha2::Sha256::new(), vec![0u8; 128 << 10], 0u64, 0u8);
        loop {
            let k = from.read(&mut buf).map_err(|_| lost)?;
            if k == 0 { break; }
            done += k as u64;
            if done > n.size { break; }
            sum.update(&buf[..k]); to.write_all(&buf[..k]).map_err(bad)?;
            let p = (done * 100 / n.size.max(1)) as u8;
            if p != said { said = p; far(p); }
        }
        to.sync_all().map_err(bad)?;
        let sum: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if done != n.size || sum != n.sha256 { let _ = std::fs::remove_file(&path); return Err(if done < n.size { lost.into() } else { crate::t!("It isn’t the file that was released, so it wasn’t used.").into() }); }
        Ok(path)
    }

    /// Puts it in place. True: the app has to end now, and its next start is waiting for that.
    #[cfg(windows)]
    pub(super) fn place(zip: &Path) -> Result<bool, String> {
        use std::os::windows::process::CommandExt;
        let out = zip.with_extension("d");
        let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join(r"System32\tar.exe");
        std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        let ok = std::process::Command::new(tar).arg("-xf").arg(zip).arg("-C").arg(&out).creation_flags(0x0800_0000).status().is_ok_and(|s| s.success());
        if !ok { return Err(crate::t!("It couldn’t be unpacked.").into()); }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        swap(&out.join("zedTV"), &exe)?;
        std::process::Command::new(&exe).args(["--after", &std::process::id().to_string()]).spawn().map_err(|e| crate::tf!("updates.startAgainFailed", "error" => e))?;
        Ok(true)
    }

    /// Every file of `new` beside `exe`, the app's own two under the names they have there. Windows lets a file in use be renamed,
    /// so the old ones step aside, and come back if anything fails.
    #[cfg(any(windows, test))]
    pub(super) fn swap(new: &Path, exe: &Path) -> Result<(), String> {
        let home = exe.parent().ok_or(crate::t!("zedTV’s folder can’t be found."))?;
        let files: Vec<(PathBuf, PathBuf)> = std::fs::read_dir(new).map_err(|e| e.to_string())?.flatten().map(|f| {
            let name = f.file_name().to_string_lossy().into_owned();
            let to = match name.as_str() { "zedTV.exe" => exe.to_path_buf(), "zedTV.dll" => exe.with_extension("dll"), n => home.join(n) };
            (f.path(), to)
        }).collect();
        if !["zedTV.exe", "zedTV.dll"].iter().all(|n| new.join(n).is_file()) { return Err(crate::t!("It’s missing a part, so nothing was changed.").into()); }
        let beside = |p: &Path, end: &str| PathBuf::from(format!("{}{end}", p.display()));
        let cant = |e: std::io::Error| crate::tf!("updates.folderChangeFailed", "error" => e);
        // All of it is beside the old before anything moves.
        for (from, to) in &files {
            if let Err(e) = std::fs::copy(from, beside(to, ".new")) { for (_, to) in &files { let _ = std::fs::remove_file(beside(to, ".new")); } return Err(cant(e)); }
        }
        let mut moved = Vec::new();
        for (_, to) in &files {
            let (old, fresh) = (beside(to, ".old"), beside(to, ".new"));
            let _ = std::fs::remove_file(&old);
            let had = to.exists();
            let r = if had { std::fs::rename(to, &old) } else { Ok(()) };
            let r = r.and_then(|_| { moved.push((to.clone(), old.clone(), had)); std::fs::rename(&fresh, to) });
            if let Err(e) = r {
                for (to, old, had) in moved.iter().rev() { let _ = std::fs::remove_file(to); if *had { let _ = std::fs::rename(old, to); } }
                for (_, to) in &files { let _ = std::fs::remove_file(beside(to, ".new")); }
                return Err(cant(e));
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn place(zip: &Path) -> Result<bool, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).ok_or(crate::t!("zedTV isn’t running as an app here."))?;
        // macOS runs an app straight from its download in a place of its own, where nothing can be changed.
        if app.to_string_lossy().contains("/AppTranslocation/") { return Err(crate::t!("Move zedTV to Applications first, and open it from there.").into()); }
        let home = app.parent().ok_or(crate::t!("zedTV’s folder can’t be found."))?;
        let (out, old) = (home.join(".zedTV-new"), home.join(".zedTV-old.app"));
        let _ = std::fs::remove_dir_all(&out);
        let ok = std::process::Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(zip).arg(&out).status().is_ok_and(|s| s.success());
        if !ok || !out.join("zedTV.app/Contents/MacOS/zedTV").is_file() { let _ = std::fs::remove_dir_all(&out); return Err(crate::t!("zedTV’s folder can’t be changed.").into()); }
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(app, &old).map_err(|e| crate::tf!("updates.replaceFailed", "error" => e))?;
        if let Err(e) = std::fs::rename(out.join("zedTV.app"), app) { let _ = std::fs::rename(&old, app); return Err(crate::tf!("updates.replaceFailed", "error" => e)); }
        let _ = std::fs::remove_dir_all(&out);
        std::process::Command::new("/bin/sh").args(["-c", "n=0; while kill -0 \"$1\" 2>/dev/null && [ $n -lt 75 ]; do sleep 0.2; n=$((n+1)); done; exec /usr/bin/open \"$2\"", "sh", &std::process::id().to_string()]).arg(app)
            .spawn().map_err(|e| crate::tf!("updates.reopenNeeded", "error" => e))?;
        Ok(true)
    }

    #[cfg(target_os = "android")]
    pub(super) fn place(apk: &Path) -> Result<bool, String> { crate::android::notice("update", apk.to_string_lossy().into_owned()); Ok(false) }

    #[cfg(all(target_os = "linux", feature = "mpv"))]
    pub(super) fn place(new: &Path) -> Result<bool, String> {
        use std::os::unix::fs::PermissionsExt;
        if super::packaged() {
            // The system's own installer opens it, and asks for the password.
            return std::process::Command::new("xdg-open").arg(new).spawn().map(|_| false).map_err(|e| crate::tf!("updates.replaceFailed", "error" => e));
        }
        let app = crate::linux::file().ok_or(crate::t!("zedTV isn’t running from its AppImage here."))?;
        let home = app.parent().ok_or(crate::t!("zedTV’s folder can’t be found."))?;
        let cant = |e: std::io::Error| crate::tf!("updates.folderChangeFailed", "error" => e);
        // Beside it first, as only within one disk does a file take another's place at once. The running one stays open meanwhile.
        let beside = home.join(".zedTV-new.AppImage");
        let r = std::fs::copy(new, &beside).and_then(|_| std::fs::set_permissions(&beside, std::fs::Permissions::from_mode(0o755))).and_then(|_| std::fs::rename(&beside, &app));
        if let Err(e) = r { let _ = std::fs::remove_file(&beside); return Err(cant(e)); }
        std::process::Command::new("/bin/sh").args(["-c", "n=0; while kill -0 \"$1\" 2>/dev/null && [ $n -lt 75 ]; do sleep 0.2; n=$((n+1)); done; exec \"$2\"", "sh", &std::process::id().to_string()]).arg(&app)
            .env_remove("APPIMAGE").env_remove("APPDIR").env_remove("ARGV0").env_remove("OWD").current_dir(home)
            .spawn().map_err(|e| crate::tf!("updates.reopenNeeded", "error" => e))?;
        Ok(true)
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "android", all(target_os = "linux", feature = "mpv"))))]
    pub(super) fn place(_: &Path) -> Result<bool, String> { Err(crate::t!("There’s none for this system.").into()) }

    /// What the last update left: the files that stepped aside.
    pub(super) fn tidy() {
        #[cfg(windows)]
        if let Some(home) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.to_path_buf())) {
            for f in std::fs::read_dir(&home).into_iter().flatten().flatten() {
                let n = f.file_name().to_string_lossy().to_lowercase();
                if n.ends_with(".dll.old") || n.ends_with(".exe.old") { let _ = std::fs::remove_file(f.path()); }
            }
            // Windows' list of apps has the version the installer wrote.
            if home.join("uninstall.exe").is_file() {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new("reg.exe").args(["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\app.jasktv.desktop", "/v", "DisplayVersion", "/d", super::HERE, "/f"])
                    .creation_flags(0x0800_0000).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(home) = std::env::current_exe().ok().and_then(|e| Some(e.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"))?.parent()?.to_path_buf())) { let _ = std::fs::remove_dir_all(home.join(".zedTV-old.app")); }
        if let Some(dir) = crate::prefs::Prefs::path().and_then(|p| Some(p.parent()?.join("update"))) { let _ = std::fs::remove_dir_all(dir); }
    }
}

/// What Android's installer said, where it didn't put the update in place.
#[cfg(target_os = "android")]
pub static SAID: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

impl State {
    /// The account's own builds are followed, and there are some.
    pub(crate) fn canary_channel(&self) -> bool { self.prefs.canary && self.updates.canary.is_some() }
    pub(crate) fn dev_channel(&self) -> bool { self.prefs.dev_channel.unwrap_or(HERE.contains("-dev.")) }

    /// Looks when it's time to. Nothing is fetched by itself.
    pub(crate) fn poll_updates(&mut self, now: f64) {
        if !Updates::offered() || cfg!(test) { return; }
        #[cfg(target_os = "android")]
        if let Some(why) = SAID.lock().unwrap_or_else(|e| e.into_inner()).take() {
            if let Step::Placing(n) = &self.updates.step { self.updates.step = if why.is_empty() { Step::Found(n.clone()) } else { Step::Failed(n.clone(), why) }; }
        }
        let first = self.updates.next.is_none();
        let next = *self.updates.next.get_or_insert(now + 20.0);
        #[cfg(not(target_arch = "wasm32"))]
        if first { std::thread::spawn(native::tidy); }
        let _ = first;
        if now >= next && !matches!(self.updates.step, Step::Getting(..) | Step::Placing(_)) { self.look_for_update(false); }
    }

    /// Asks GitHub. `asked`: somebody pressed for it, and sees that it's being done.
    pub(crate) fn look_for_update(&mut self, asked: bool) {
        // The account's own come as they are made, and asking for them costs nobody anything.
        self.updates.next = Some(self.clock + if self.canary_channel() { 600.0 } else { 6.0 * 3600.0 });
        if asked { self.updates.step = Step::Asking; }
        // Whether the account has builds of its own is core's to say, each time.
        crate::net::get(&self.handle, "/api/canary", move |s: &mut State, r: Result<Option<Canary>, String>, _| {
            if let Ok(n) = r { s.updates.canary = n.filter(|n| !n.from.is_empty()); }
            s.look_there(asked);
        });
    }

    fn look_there(&mut self, asked: bool) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (handle, dev) = (self.handle.clone(), self.dev_channel());
            let canary = self.updates.canary.clone().filter(|_| self.prefs.canary);
            std::thread::spawn(move || {
                let canary_now = canary.is_some();
                let r = match &canary { Some(n) => native::ask_canary(n), None => native::ask(dev) };
                if let Err(e) = &r { eprintln!("jasktv: updates: {e}"); }
                handle.update(move |s: &mut State, tx| {
                    // The channel changed meanwhile, and was asked about by itself.
                    if s.dev_channel() != dev || s.canary_channel() != canary_now || matches!(s.updates.step, Step::Getting(..) | Step::Placing(_)) { return; }
                    s.updates.step = match r { Ok(Some(n)) => Step::Found(n), Ok(None) => Step::Newest, Err(_) if asked => Step::NoAnswer, Err(_) => return };
                    tx.animated();
                });
            });
        }
    }

    /// 0: Release, 1: Dev, 2: the account's own canary builds.
    pub(crate) fn update_channel(&self) -> usize { if self.canary_channel() { 2 } else { self.dev_channel() as usize } }

    pub(crate) fn set_update_channel(&mut self, channel: usize) {
        if self.update_channel() == channel { return; }
        self.prefs.canary = channel == 2;
        if channel < 2 { self.prefs.dev_channel = Some(channel == 1); }
        self.save_prefs_checked();
        self.look_for_update(true);
    }

    pub(crate) fn update_now(&mut self) {
        let (Step::Found(n) | Step::Failed(n, _)) = &self.updates.step else { return };
        let n = n.clone();
        self.updates.step = Step::Getting(n.clone(), 0);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let handle = self.handle.clone();
            std::thread::spawn(move || {
                let (h, m) = (handle.clone(), n.clone());
                let r = native::fetch(&n, |p| { let m = m.clone(); h.update(move |s: &mut State, tx| { s.updates.step = Step::Getting(m, p); tx.animated(); }); });
                let (m, h) = (n.clone(), handle.clone());
                let r = r.and_then(|file| { h.update(move |s: &mut State, tx| { s.updates.step = Step::Placing(m); tx.animated(); }); native::place(&file) });
                match r {
                    Ok(true) => handle.quit(),
                    Ok(false) => {}
                    Err(why) => { eprintln!("jasktv: update: {why}"); handle.update(move |s: &mut State, tx| { s.updates.step = Step::Failed(n, why); tx.animated(); }); }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, pre: bool, file: &str) -> serde_json::Value {
        json!({ "tag_name": tag, "draft": false, "prerelease": pre, "assets": [{ "name": file, "size": 5, "digest": "sha256:AB",
            "browser_download_url": format!("https://github.com/jask-aran/jaskTV/releases/download/{tag}/{file}") }] })
    }

    #[test]
    fn a_canary_build_is_only_taken_from_a_signed_list() {
        // The sum is Python's hmac's.
        let key = "0123456789abcdef0123456789abcdef";
        let list = br#"{"files":[{"name":"a","build":"202612311730","size":5,"sha256":"AB"}]}"#;
        let sig = "a2c2f355b8cc4257cb5b059ac21c014798190f365a0308fa1e9072e7c77e2f3d";
        let got = |sig: &str, key: &str, here| pick_canary(list, sig, key, "http://x:1/", "a", here);
        let n = got(sig, key, None).unwrap().unwrap();
        assert_eq!((n.url.as_str(), n.version.as_str(), n.size, n.sha256.as_str()), ("http://x:1/202612311730/a", "Canary 2026-12-31 17:30", 5, "ab"));
        assert_eq!(got(sig, key, Some("202612311730")), Ok(None), "this is it");
        assert!(got(sig, key, Some("202612301730")).unwrap().is_some());
        assert_eq!(pick_canary(list, sig, key, "http://x:1", "b", None), Ok(None), "none for this device");
        assert!(got(&sig.replace('a', "b"), key, None).is_err() && got(sig, "0123456789abcdef0123456789abcdeX", None).is_err() && got("", key, None).is_err() && got(sig, "", None).is_err());
    }

    #[test]
    fn versions_sort() {
        let v = ["0.9.0", "1.0.0-dev.2", "1.0.0-dev.10", "1.0.0", "1.0.1-dev.1", "1.10.0"];
        assert!(v.windows(2).all(|w| order(w[0]).unwrap() < order(w[1]).unwrap()));
        assert_eq!(order("v1.0.0"), order("1.0.0"));
        assert!(["", "1.0", "1.0.0.0", "1.0.0-rc.1", "x"].iter().all(|v| order(v).is_none()));
        assert!(order(HERE).is_some());
    }

    #[test]
    fn each_channel_gets_its_own() {
        let all = json!([release("v1.2.0", false, "jasktv.apk"), release("v1.1.0-dev.2", true, "a"), release("v1.0.1", false, "a"), release("v1.1.0-dev.1", true, "a")]);
        let on = |here, dev| pick(&all, "a", here, dev).map(|n| n.version);
        assert_eq!(on("1.0.0", false).as_deref(), Some("1.0.1"));
        assert_eq!(on("1.0.0", true).as_deref(), Some("1.1.0-dev.2"));
        assert_eq!(on("1.0.1", false), None);
        assert_eq!(on("1.1.0-dev.2", false), None, "back on Release it waits there until that passes it");
        assert_eq!(on("1.1.0-dev.2", true), None);
        // The app from before has a higher number, and no file for this one.
        assert_eq!(pick(&all, "zedTV-android.apk", "1.0.0", true), None);
        // One that is only a draft, or whose file isn't vouched for or is somewhere else.
        for (k, v) in [("draft", json!(true)), ("assets", json!([{ "name": "a", "size": 5, "browser_download_url": "https://github.com/jask-aran/jaskTV/releases/download/v9.0.0/a" }])),
            ("assets", json!([{ "name": "a", "size": 5, "digest": "sha256:ab", "browser_download_url": "https://example.com/a" }]))] {
            let mut r = release("v9.0.0", false, "a"); r[k] = v;
            assert_eq!(pick(&json!([r]), "a", "1.0.0", true), None);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_files_change_places_or_none_do() {
        let dir = std::env::temp_dir().join(format!("zedtv-swap-{}", std::process::id()));
        let (new, home) = (dir.join("new"), dir.join("home"));
        for d in [&new, &home] { std::fs::create_dir_all(d).unwrap(); }
        let exe = home.join("jasktv-rune.exe");
        for (p, t) in [(new.join("zedTV.exe"), "2"), (new.join("av.dll"), "2"), (exe.clone(), "1"), (home.join("jasktv-rune.dll"), "1"), (home.join("av.dll"), "1")] { std::fs::write(p, t).unwrap(); }
        let read = |n: &str| std::fs::read_to_string(home.join(n)).unwrap_or_default();
        assert!(native::swap(&new, &exe).is_err(), "a part is missing");
        assert_eq!((read("jasktv-rune.exe"), read("av.dll")), ("1".into(), "1".into()));
        std::fs::write(new.join("zedTV.dll"), "2").unwrap();
        native::swap(&new, &exe).unwrap();
        assert_eq!((read("jasktv-rune.exe"), read("jasktv-rune.dll"), read("av.dll")), ("2".into(), "2".into(), "2".into()));
        assert_eq!(read("jasktv-rune.dll.old"), "1");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(any(target_arch = "wasm32", windows, target_os = "macos", target_os = "android", all(target_os = "linux", feature = "mpv"))))]
    #[test]
    fn the_updater_explains_no_update_for_this_system_in_the_chosen_language() {
        let _locale = crate::i18n::lock_locale();
        let _rune = rune::labels::test_lock();
        struct English;
        impl Drop for English { fn drop(&mut self) { crate::i18n::install(crate::i18n::LanguagePref::En); } }
        let _english = English;
        crate::i18n::install(crate::i18n::LanguagePref::Es);
        assert_eq!(native::place(std::path::Path::new("unused")), Err("No hay ninguna para este sistema.".into()));
    }

    /// The real releases, one fetched and put in place of made-up files: cargo test … from_github -- --ignored --nocapture
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore]
    fn from_github() {
        let _locale = crate::i18n::lock_locale();
        let all: serde_json::Value = native::releases().unwrap();
        for f in ["zedTV-android-64bit.apk", "zedTV-android-32bit.apk", "zedTV-linux.AppImage", "zedTV-mac.zip", "zedTV-windows.zip"] {
            println!("{f}: release {:?}, dev {:?}", pick(&all, f, "0.0.1", false).map(|n| n.version), pick(&all, f, "0.0.1", true).map(|n| n.version));
        }
        let n = pick(&all, "zedTV-windows.zip", "0.0.1", true).unwrap();
        let mut told = 0;
        let zip = native::fetch(&n, |_| told += 1).unwrap();
        println!("fetched {} bytes, told {told} times", std::fs::metadata(&zip).unwrap().len());
        assert!(native::fetch(&Newer { sha256: "00".into(), ..n.clone() }, |_| {}).unwrap_err().contains("wasn’t used"));
    }
}
