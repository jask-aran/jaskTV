//! The desktop app's exe. On Windows it is only a door: the app is the library beside it, `<this exe's name>.dll`
//! (or cargo's own `jasktv_rune.dll`). The virus scanner reads a whole exe each time it starts, 0.35 s for the
//! app's 92 MB, while a library it has already looked at loads in a few milliseconds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() { jasktv_rune::start(); }

#[cfg(windows)]
fn main() {
    use windows::core::{s, HSTRING};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let exe = std::env::current_exe().unwrap_or_default();
    let beside = [exe.with_extension("dll"), exe.with_file_name("jasktv_rune.dll")];
    let Some(path) = beside.iter().find(|p| p.is_file()) else {
        fail(&format!("jaskTV can't start: {} is missing. Copy it back beside the app.", beside[0].display()));
    };
    // SAFETY: the library is the app's own, and `jasktv_start` takes and returns nothing (lib.rs).
    unsafe {
        let app = LoadLibraryW(&HSTRING::from(path.as_path())).unwrap_or_else(|e| fail(&format!("jaskTV can't start: {} didn't load ({e}).", path.display())));
        let Some(start) = GetProcAddress(app, s!("jasktv_start")) else { fail(&format!("jaskTV can't start: {} is not the app.", path.display())) };
        std::mem::transmute::<_, extern "C" fn()>(start)();
    }
}

#[cfg(windows)]
fn fail(why: &str) -> ! {
    use windows::core::{h, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
    eprintln!("{why}");
    // SAFETY: a plain message box with no owner.
    unsafe { MessageBoxW(None, &HSTRING::from(why), h!("jaskTV"), MB_ICONERROR); }
    std::process::exit(1)
}
