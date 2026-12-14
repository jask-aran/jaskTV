//! Updating the server from its own web page. A new build is staged beside the server as
//! jasktv-core-update(.exe); Update stops the services, hands over to a small detached script that swaps the files
//! once this server has exited and starts it again (on Windows through its startup task, so it stays SYSTEM; on
//! Linux by running the new binary in this one's place). The previous build is kept as jasktv-core-old.

use std::path::PathBuf;

fn exe_name(stem: &str) -> String { if cfg!(windows) { format!("{stem}.exe") } else { stem.to_string() } }

pub fn staged() -> PathBuf { crate::base_dir().join(exe_name("jasktv-core-update")) }

/// The staged build's version ("0.4.0"), when there is one that runs.
pub fn staged_version() -> Option<String> {
    let p = staged();
    if !p.exists() { return None; }
    let mut c = std::process::Command::new(&p);
    c.arg("--version");
    #[cfg(windows)] { use std::os::windows::process::CommandExt; c.creation_flags(0x0800_0000); }
    let out = c.output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|v| !v.is_empty())
}

/// Swaps in the staged build and restarts. Returns only on failure.
pub fn apply(stop_services: impl FnOnce()) -> String {
    let dir = crate::base_dir();
    let (cur, new, old) = (dir.join(exe_name("jasktv-core")), staged(), dir.join(exe_name("jasktv-core-old")));
    if staged_version().is_none() { return "No working update is staged".into(); }
    stop_services();
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        // Waits for this server to exit (its file unlocks), swaps, and starts the task again.
        let script = dir.join("update-swap.cmd");
        let body = format!("@echo off\r\nfor /l %%i in (1,1,30) do (\r\n  move /Y \"{c}\" \"{o}\" >nul 2>&1 && goto swapped\r\n  ping -n 2 127.0.0.1 >nul\r\n)\r\nschtasks /Run /TN jasktv-core >nul\r\nexit /b 1\r\n:swapped\r\nmove /Y \"{n}\" \"{c}\" >nul\r\nschtasks /Run /TN jasktv-core >nul\r\n",
            c = cur.display(), o = old.display(), n = new.display());
        if let Err(e) = std::fs::write(&script, body) { return format!("couldn't write the update script: {e}"); }
        let mut c = std::process::Command::new("cmd.exe");
        c.args(["/c", &script.display().to_string()]).current_dir(&dir);
        // Detached, in its own group, out of the task's job so it outlives this server.
        let spawned = c.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0100_0000 | 0x0800_0000).spawn()
            .or_else(|_| c.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0800_0000).spawn());
        if let Err(e) = spawned { return format!("couldn't start the update: {e}"); }
        eprintln!("jasktv-core: updating; restarting in a moment");
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::process::exit(0);
    }
    #[cfg(not(windows))] {
        use std::os::unix::process::CommandExt;
        let _ = std::fs::rename(&cur, &old);
        if let Err(e) = std::fs::rename(&new, &cur) { let _ = std::fs::rename(&old, &cur); return format!("couldn't swap: {e}"); }
        let err = std::process::Command::new(&cur).args(std::env::args().skip(1)).exec();
        format!("couldn't restart: {err}")
    }
}
