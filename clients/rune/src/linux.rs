//! The app on Linux, where it is one file (an AppImage, tools/rune-linux.sh) that nobody installs: one of it at a time, and its
//! place in the menu, which also gives the window its icon. The player is mac.rs.
use std::path::{Path, PathBuf};

const ID: &str = "app.jasktv";

/// The file the app was started from, where it was started from one.
pub(crate) fn file() -> Option<PathBuf> { std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file()) }

/// False where it's open already: that one comes forward.
pub(crate) fn first() -> bool {
    rune::set_app_id(ID);
    if !rune::single_instance(ID) { return false; }
    // Where the app is kept is in the variable that mac::init set.
    if let (Some(app), Some(data)) = (file(), std::env::var_os("APPDATA")) {
        if let Err(e) = in_menu(&app, Path::new(&data)) { eprintln!("jasktv: the menu: {e}"); }
    }
    true
}

/// Written again when the file was moved. Menus leave out an entry whose `TryExec` is gone.
fn in_menu(app: &Path, data: &Path) -> std::io::Result<()> {
    let entry = entry(app);
    let to = data.join("applications").join(format!("{ID}.desktop"));
    if std::fs::read_to_string(&to).is_ok_and(|t| t == entry) { return Ok(()); }
    let icons = data.join("icons/hicolor/256x256/apps");
    std::fs::create_dir_all(&icons)?;
    std::fs::write(icons.join(format!("{ID}.png")), include_bytes!("../assets/icon-256.png"))?;
    std::fs::create_dir_all(data.join("applications"))?;
    std::fs::write(to, entry)
}

fn entry(app: &Path) -> String {
    let path = app.to_string_lossy();
    // Within quotes these four are escaped, and that once more as the file's own; a percent sign is doubled.
    let exec: String = path.chars().flat_map(|c| match c { '"' | '`' | '$' | '\\' => vec!['\\', '\\', c], '%' => vec!['%', '%'], c => vec![c] }).collect();
    format!("[Desktop Entry]\nType=Application\nName=zedTV\nComment=Movies, shows and live TV\nExec=\"{exec}\" %u\nTryExec={}\nIcon={ID}\nStartupWMClass={ID}\nCategories=AudioVideo;Video;Player;TV;\n", path.replace('\\', "\\\\"))
}
