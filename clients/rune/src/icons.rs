//! Line icons (24-unit grid, drawn in the element's colour), after the Material outlined set the desktop app uses.
use rune::Icon;

macro_rules! icon {
    ($name:ident, $body:expr) => {
        pub static $name: Icon = Icon { name: concat!("jasktv-", stringify!($name)), view: 24.0, body: $body };
    };
}

icon!(MOVIE, r#"<rect x="3" y="5" width="18" height="14" rx="2" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M3 9h18M8 5l2 4M13 5l2 4M18 5l2 4" stroke="currentColor" stroke-width="1.7" fill="none" stroke-linecap="round"/>"#);
icon!(TV, r#"<rect x="3" y="6" width="18" height="12" rx="2" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M8 21h8M9 3l3 3 3-3" stroke="currentColor" stroke-width="1.7" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(LIVE, r#"<rect x="3" y="7" width="18" height="13" rx="2" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M8 3l4 4 4-4" stroke="currentColor" stroke-width="1.7" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M10 11v5l4-2.5z" fill="currentColor"/>"#);
icon!(PHONE, r#"<rect x="7" y="2" width="10" height="20" rx="2" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M11 18.5h2" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#);
icon!(TABLET, r#"<rect x="4" y="2.5" width="16" height="19" rx="2" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M11 18.5h2" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#);
icon!(LIBRARY, r#"<path d="M5 4h11a2 2 0 0 1 2 2v14l-7.5-4L3 20V6a2 2 0 0 1 2-2z" stroke="currentColor" stroke-width="1.7" fill="none" stroke-linejoin="round"/><path d="M20 7v13" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#);
icon!(HOME, r#"<path d="M3 10.5L12 3l9 7.5M5 9.5V21h14V9.5M9.5 21v-6h5v6" stroke="currentColor" stroke-width="1.7" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(SEARCH, r#"<circle cx="10.5" cy="10.5" r="6" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M15 15l5 5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#);
icon!(PLAY, r#"<path d="M7 4.5v15a1 1 0 0 0 1.5.86l12.5-7.5a1 1 0 0 0 0-1.72L8.5 3.64A1 1 0 0 0 7 4.5z" fill="currentColor"/>"#);
icon!(LAYERS, r#"<path d="M12 2 1.5 9 12 16 22.5 9 12 2ZM3.3 13 12 18.8 20.7 13l1.8 1.2L12 21.2 1.5 14.2 3.3 13Z" fill="currentColor"/>"#);
icon!(PAUSE, r#"<rect x="6" y="4" width="4" height="16" rx="1" fill="currentColor"/><rect x="14" y="4" width="4" height="16" rx="1" fill="currentColor"/>"#);
icon!(BACK, r#"<path d="M19 12H5M11 6l-6 6 6 6" stroke="currentColor" stroke-width="2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(SERVER, r#"<rect x="4" y="4" width="16" height="7" rx="1.5" stroke="currentColor" stroke-width="1.7" fill="none"/><rect x="4" y="13" width="16" height="7" rx="1.5" stroke="currentColor" stroke-width="1.7" fill="none"/><circle cx="8" cy="7.5" r="1" fill="currentColor"/><circle cx="8" cy="16.5" r="1" fill="currentColor"/>"#);
icon!(CLOSE, r#"<path d="M6 6l12 12M18 6L6 18" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#);
icon!(REWIND, r#"<path d="M12 1L7 5l5 4V6a7.5 7.5 0 1 1-7.3 6H2.6A9.5 9.5 0 1 0 12 4z" fill="currentColor"/><path d="M7.5 12l2-1v6M14 11a1.7 1.7 0 0 1 1.7 1.7v2.6a1.7 1.7 0 0 1-3.4 0v-2.6A1.7 1.7 0 0 1 14 11z" fill="none" stroke="currentColor" stroke-width="1.4"/>"#);
icon!(FORWARD, r#"<path d="M12 1l5 4-5 4V6a7.5 7.5 0 1 0 7.3 6h2.1A9.5 9.5 0 1 1 12 4z" fill="currentColor"/><path d="M7.5 12l2-1v6M14 11a1.7 1.7 0 0 1 1.7 1.7v2.6a1.7 1.7 0 0 1-3.4 0v-2.6A1.7 1.7 0 0 1 14 11z" fill="none" stroke="currentColor" stroke-width="1.4"/>"#);
icon!(SOUND, r#"<path d="M2 9h5l6-5v16l-6-5H2z" fill="currentColor"/><path d="M16 8q4 4 0 8M19 5q6 7 0 14" fill="none" stroke="currentColor" stroke-width="2"/>"#);
icon!(MUTE, r#"<path d="M2 9h5l6-5v16l-6-5H2z" fill="currentColor"/><path d="M16 9l6 6m0-6-6 6" stroke="currentColor" stroke-width="2"/>"#);
icon!(ASPECT, r#"<path d="M2 5h20v14H2zM6 12V9h4m4 6h4v-3" fill="none" stroke="currentColor" stroke-width="2"/>"#);
#[cfg(engine)]
icon!(CAPTIONS, r#"<path d="M2 5h20v14H2zM10 10H6v4h4m8-4h-4v4h4" fill="none" stroke="currentColor" stroke-width="2"/>"#);
icon!(SPEED, r#"<path d="M4.5 17a8.5 8.5 0 1 1 15 0" stroke="currentColor" stroke-width="2" fill="none" stroke-linecap="round"/><path d="M12 13l4-5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/><circle cx="12" cy="13" r="1.6" fill="currentColor"/>"#);
icon!(MOON, r#"<path d="M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5Z" stroke="currentColor" stroke-width="2" stroke-linejoin="round" fill="none"/>"#);
icon!(NEXT, r#"<path d="M6 5l9 7-9 7z" fill="currentColor"/><rect x="16" y="5" width="2.5" height="14" rx="1" fill="currentColor"/>"#);
icon!(FULLSCREEN, r#"<path d="M4 9V5a1 1 0 0 1 1-1h4M15 4h4a1 1 0 0 1 1 1v4M20 15v4a1 1 0 0 1-1 1h-4M9 20H5a1 1 0 0 1-1-1v-4" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#);
icon!(PIP, r#"<rect x="3" y="5" width="18" height="14" rx="2" stroke="currentColor" stroke-width="1.8" fill="none"/><rect x="12" y="11" width="7" height="5" rx="1" fill="currentColor"/>"#);
icon!(CHEVRON_LEFT, r#"<path d="M15 5l-7 7 7 7" stroke="currentColor" stroke-width="2.2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(CHEVRON_RIGHT, r#"<path d="M9 5l7 7-7 7" stroke="currentColor" stroke-width="2.2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(STAR, r#"<path d="m12 2.5 2.9 6.1 6.7.9-4.8 4.8 1.2 6.7-6-3.2-6 3.2 1.2-6.7-4.8-4.8 6.7-.9Z" stroke="currentColor" stroke-width="1.7" fill="none" stroke-linejoin="round"/>"#);
icon!(STAR_FILLED, r#"<path d="m12 2.5 2.9 6.1 6.7.9-4.8 4.8 1.2 6.7-6-3.2-6 3.2 1.2-6.7-4.8-4.8 6.7-.9Z" fill="currentColor"/>"#);
icon!(CAST, r#"<path d="M3 4h18v14h-7M3 10a8 8 0 0 1 8 8M3 14a4 4 0 0 1 4 4" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/><circle cx="3" cy="18" r="1" fill="currentColor"/>"#);
// Every way to the other devices, on every platform: a screen with a phone before it.
icon!(DEVICES, r#"<path d="M20.5 8V6.500A1.5 1.5 0 0 0 19 5H4.500A1.5 1.5 0 0 0 3 6.500V15.500M1.5 18.500H12" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/><rect x="14.5" y="10.5" width="7" height="10.5" rx="1.6" stroke="currentColor" stroke-width="1.8" fill="none"/>"#);
icon!(COMPUTER, r#"<rect x="3" y="4.5" width="18" height="12" rx="1.8" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M8.5 20h7M12 16.500V20" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#);
icon!(REMOTE, r#"<rect x="7" y="2.5" width="10" height="19" rx="3" stroke="currentColor" stroke-width="1.7" fill="none"/><circle cx="12" cy="8" r="2.2" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M10.5 14h.01M13.5 14h.01M10.5 17.500h.01M13.5 17.500h.01" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#);
icon!(BELL, r#"<path d="M6 16.5V11a6 6 0 0 1 12 0v5.5l1.5 2h-15zM10 21.5h4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(CHECK, r#"<path d="M5 12.5l4.5 4.5L19 7.5" stroke="currentColor" stroke-width="2.4" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(DOWNLOAD, r#"<path d="M12 3v10m0 0 4-4m-4 4-4-4M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(FOLDER, r#"<path d="M3 6.5a1.5 1.5 0 0 1 1.5-1.5h4.6l2.2 2.5h8.2A1.5 1.5 0 0 1 21 9v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" fill="none"/>"#);
icon!(LOCK, r#"<rect x="5" y="10.5" width="14" height="10" rx="2" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M8 10.5V7.5a4 4 0 0 1 8 0v3" stroke="currentColor" stroke-width="1.7" fill="none"/>"#);
icon!(CONTRAST, r#"<circle cx="12" cy="12" r="8.5" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M12 3.5a8.5 8.5 0 0 1 0 17z" fill="currentColor"/>"#);
icon!(INFO, r#"<circle cx="12" cy="12" r="8.5" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M12 11v5M12 8v.5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#);
icon!(SORT, r#"<path d="M8 4v16M8 4 4.5 7.5M8 4l3.5 3.5M16 20V4M16 20l-3.5-3.5M16 20l3.5-3.5" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(RETRY, r#"<path d="M20 12a8 8 0 1 1-2.34-5.66M20 4v5h-5" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(TRASH, r#"<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5" stroke="currentColor" stroke-width="1.7" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(PENCIL, r#"<path d="M4 20l1-4.5L16.5 4a2 2 0 0 1 2.8 0l.7.7a2 2 0 0 1 0 2.8L8.5 19 4 20z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" fill="none"/>"#);
icon!(PLUS, r#"<path d="M12 5v14M5 12h14" stroke="currentColor" stroke-width="2" fill="none" stroke-linecap="round"/>"#);
icon!(CUP, r#"<path d="M8 4h8v5a4 4 0 0 1-8 0zM8 5H4.5a3.5 3.5 0 0 0 3.7 5M16 5h3.5a3.5 3.5 0 0 1-3.7 5M12 13v4M8.5 20h7M10 17h4" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(CALENDAR, r#"<rect x="3.5" y="5" width="17" height="15.5" rx="2.5" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M3.5 10h17M8 3v4M16 3v4" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#);
// Remote-pad glyphs (devices.rs): stop/menu, D-pad and channel chevrons, volume −/+.
icon!(STOP, r#"<rect x="6" y="6" width="12" height="12" rx="1.5" fill="currentColor"/>"#);
icon!(MENU, r#"<path d="M4 7h16M4 12h16M4 17h16" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#);
icon!(CHEVRON_UP, r#"<path d="M5 15l7-7 7 7" stroke="currentColor" stroke-width="2.2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(CHEVRON_DOWN, r#"<path d="M5 9l7 7 7-7" stroke="currentColor" stroke-width="2.2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(VOLUME_DOWN, r#"<path d="M2 9h5l6-5v16l-6-5H2z" fill="currentColor"/><path d="M16 12h6" stroke="currentColor" stroke-width="2" stroke-linecap="round" fill="none"/>"#);
icon!(VOLUME_UP, r#"<path d="M2 9h5l6-5v16l-6-5H2z" fill="currentColor"/><path d="M16 12h6M19 9v6" stroke="currentColor" stroke-width="2" stroke-linecap="round" fill="none"/>"#);

/// The wordmark: the name since 2026-12-30 (Archivo at its widest and heaviest, as outlines).
pub static WORDMARK: Icon = Icon::svg("zedtv-wordmark", r#"<svg viewBox="0 0 122.4 23.3"><path fill="currentColor" d="M-0.01 22.92V20.87L8.91 10.69H0.47V6.23H19.75V8.19L10.71 18.46H20.07V22.92ZM32.78 23.3Q29.21 23.3 26.5 22.38Q23.8 21.47 22.3 19.52Q20.8 17.58 20.8 14.57Q20.8 11.63 22.28 9.69Q23.77 7.75 26.39 6.8Q29.02 5.85 32.46 5.85Q36.07 5.85 38.69 6.77Q41.31 7.68 42.74 9.61Q44.16 11.54 44.16 14.57V15.78H28.19Q28.26 16.95 28.79 17.74Q29.33 18.53 30.36 18.91Q31.39 19.28 32.84 19.28Q33.79 19.28 34.53 19.1Q35.28 18.91 35.78 18.57Q36.29 18.24 36.54 17.83Q36.79 17.42 36.79 16.98H44.13Q44.13 18.56 43.23 19.74Q42.33 20.93 40.76 21.72Q39.2 22.51 37.14 22.9Q35.09 23.3 32.78 23.3ZM28.23 12.55H36.57Q36.57 12.01 36.32 11.54Q36.07 11.07 35.58 10.69Q35.09 10.31 34.37 10.09Q33.66 9.86 32.78 9.86Q31.39 9.86 30.44 10.23Q29.49 10.59 28.94 11.21Q28.38 11.82 28.23 12.55ZM54.18 23.3Q51.68 23.3 49.66 22.37Q47.64 21.43 46.44 19.51Q45.23 17.58 45.23 14.57Q45.23 11.57 46.44 9.64Q47.64 7.71 49.66 6.78Q51.68 5.85 54.18 5.85Q55.1 5.85 56.17 6.05Q57.25 6.26 58.26 6.75Q59.27 7.24 59.97 8.06H60.25V0H67.33V22.92H61.58L61.04 20.33H60.76Q59.46 22 57.74 22.65Q56.02 23.3 54.18 23.3ZM56.36 18.37Q57.75 18.37 58.62 17.86Q59.49 17.36 59.89 16.5Q60.28 15.65 60.28 14.67V14.48Q60.28 13.72 60.06 13.06Q59.84 12.39 59.37 11.89Q58.89 11.38 58.15 11.08Q57.41 10.78 56.36 10.78Q54.97 10.78 54.1 11.27Q53.23 11.76 52.82 12.55Q52.41 13.34 52.41 14.29V14.86Q52.41 15.81 52.82 16.61Q53.23 17.42 54.1 17.89Q54.97 18.37 56.36 18.37ZM78.24 22.92V7.14H69.01V1.17H95.28V7.14H86.05V22.92ZM103.85 22.92 93.26 1.17H101.92L105.9 10.31Q106.12 10.78 106.47 11.68Q106.82 12.58 107.2 13.58Q107.58 14.57 107.86 15.4H108.08Q108.34 14.67 108.69 13.72Q109.03 12.77 109.4 11.86Q109.76 10.94 110.04 10.31L114.09 1.17H122.41L111.82 22.92Z"/></svg>"#);
/// Its height for its width.
pub const WORDMARK_TALL: f32 = 23.3 / 122.4;
/// How wide it is on a Mac's sidebar, a TV's bar and a phone's header.
pub const WORDMARK_W: [f32; 3] = [112.0, 100.0, 114.0];
/// Geometric 4K wordmark, adapted from the CC0 vector at https://www.svgrepo.com/svg/303334/4k-logo.
/// The HD and FHD lettering use matching proportions. These identify video resolution.
pub static QUALITY_4K: Icon = Icon::svg("jasktv-quality-4k", r#"<svg viewBox="34.366 20.83 181.269 53.34"><path fill="currentColor" d="M115.199 20.83v35.977h10.493v9.992h-10.493v7.371H93.713v-8.369H40.248c-8.995 0-4.997-8.994-4.997-8.994S84.219 21.33 85.718 20.83h29.481zM93.963 32.571l-30.98 21.61h30.98v-21.61zM129.064 20.83v53.34h22.112V52.059l35.226 22.111h29.233l-46.971-28.857 43.723-24.483h-27.983l-33.478 19.612V20.83z"/></svg>"#);
// F and H have 17-unit stems; D is widened to match (52 units: 17-unit stems and an 18-unit
// counter) instead of the old narrow 44-unit D, and uses explicit cubics so every renderer draws
// the same outer contour and counter.
pub static QUALITY_FHD: Icon = Icon::svg("jasktv-quality-fhd", r#"<svg viewBox="0 0 176 54"><path fill="currentColor" fill-rule="evenodd" d="M0 0H49V11H17V23H45V34H17V54H0ZM56 0H73V21H99V0H116V54H99V33H73V54H56ZM124 0H146C164 0 176 11 176 27C176 43 164 54 146 54H124ZM141 11V43H146C156 43 159 37 159 27C159 17 156 11 146 11Z"/></svg>"#);
pub static QUALITY_HD: Icon = Icon::svg("jasktv-quality-hd", r#"<svg viewBox="56 0 120 54"><path fill="currentColor" fill-rule="evenodd" d="M56 0H73V21H99V0H116V54H99V33H73V54H56ZM124 0H146C164 0 176 11 176 27C176 43 164 54 146 54H124ZM141 11V43H146C156 43 159 37 159 27C159 17 156 11 146 11Z"/></svg>"#);
icon!(GEAR, r#"<circle cx="12" cy="12" r="3" stroke="currentColor" stroke-width="1.7" fill="none"/><path d="M12 3.5l1.6 2.2 2.7-.6.6 2.7 2.2 1.6-1.2 2.6 1.2 2.6-2.2 1.6-.6 2.7-2.7-.6L12 20.5l-1.6-2.2-2.7.6-.6-2.7-2.2-1.6 1.2-2.6-1.2-2.6 2.2-1.6.6-2.7 2.7.6z" stroke="currentColor" stroke-width="1.7" fill="none" stroke-linejoin="round"/>"#);

// A ring, and a third of it from the top.
icon!(RING, r#"<circle cx="12" cy="12" r="9" stroke="currentColor" stroke-width="3" fill="none"/>"#);
icon!(RING_PART, r#"<path d="M12 3A9 9 0 0 1 19.79 16.5" stroke="currentColor" stroke-width="3" stroke-linecap="round" fill="none"/>"#);
