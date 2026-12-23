//! Updating the server from its own web page. A new build is staged beside the server as
//! jasktv-core-update(.exe); Update stops the services, swaps the files and restarts (on Windows the startup
//! script's loop starts the new build, so it stays SYSTEM; on Linux the new binary runs in this one's place). The previous build is kept as jasktv-core-old.

use std::path::PathBuf;

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

pub fn staged() -> PathBuf {
    crate::base_dir().join(exe_name("jasktv-core-update"))
}

/// The staged build's version ("0.4.0"), when there is one that runs.
pub fn staged_version() -> Option<String> {
    let p = staged();
    if !p.exists() {
        return None;
    }
    let mut c = std::process::Command::new(&p);
    c.arg("--version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let out = c.output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|v| !v.is_empty())
}

/// Swaps in the staged build and restarts. Returns only on failure.
pub fn apply(stop_services: impl FnOnce()) -> String {
    let dir = crate::base_dir();
    let (cur, new, old) = (
        dir.join(exe_name("jasktv-core")),
        staged(),
        dir.join(exe_name("jasktv-core-old")),
    );
    if staged_version().is_none() {
        return "No working update is staged".into();
    }
    stop_services();
    #[cfg(windows)]
    {
        // Windows lets a running program's file be renamed: move this build aside, put the new one in its place,
        // leave a marker and exit. The startup script (run-core.cmd) runs the server in a loop and starts it again
        // when the marker is there, inside the same task, so nothing has to outlive this process.
        let _ = std::fs::remove_file(&old);
        if let Err(e) = std::fs::rename(&cur, &old) {
            return format!("couldn't move this build aside: {e}");
        }
        if let Err(e) = std::fs::rename(&new, &cur) {
            let _ = std::fs::rename(&old, &cur);
            return format!("couldn't put the update in place: {e}");
        }
        if let Err(e) = std::fs::write(dir.join("restart.flag"), "update") {
            return format!("updated, but couldn't ask for a restart: {e}");
        }
        eprintln!("jasktv-core: updated; restarting");
        std::process::exit(0);
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        let _ = std::fs::rename(&cur, &old);
        if let Err(e) = std::fs::rename(&new, &cur) {
            let _ = std::fs::rename(&old, &cur);
            return format!("couldn't swap: {e}");
        }
        let err = std::process::Command::new(&cur)
            .args(std::env::args().skip(1))
            .exec();
        format!("couldn't restart: {err}")
    }
}
