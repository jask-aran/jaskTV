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
// Sharing, copying, sending and entering: the room sheet's own actions, drawn like the rest.
icon!(SHARE, r#"<circle cx="18" cy="5" r="3" stroke="currentColor" stroke-width="1.8" fill="none"/><circle cx="6" cy="12" r="3" stroke="currentColor" stroke-width="1.8" fill="none"/><circle cx="18" cy="19" r="3" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M8.7 10.7l6.6-4.4M8.7 13.3l6.6 4.4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" fill="none"/>"#);
icon!(COPY, r#"<rect x="8" y="8" width="12" height="12" rx="2" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#);
icon!(PEOPLE, r#"<circle cx="9" cy="8" r="3.500" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M2.500 19.500c.4-3.700 3-5.700 6.500-5.700s6.100 2 6.500 5.700M15.500 4.800a3.500 3.500 0 0 1 0 6.400M18 14.300c2 .8 3.200 2.600 3.500 5.200" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(CHAT, r#"<path d="M5.500 4h13A2.500 2.500 0 0 1 21 6.500v8a2.500 2.500 0 0 1-2.500 2.500H11l-4.500 4v-4h-1A2.500 2.500 0 0 1 3 14.500v-8A2.500 2.500 0 0 1 5.500 4z" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linejoin="round"/>"#);
icon!(SEND, r#"<path d="M21 3 3 10.5l7 3.5 3.5 7zM10 14 21 3" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
icon!(ENTER, r#"<path d="M14 4h4a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-4M3 12h12M11 8l4 4-4 4" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#);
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

/// The wordmark: the name in Druk Wide Super, as outlines (the font itself ships nowhere).
pub static WORDMARK: Icon = Icon::svg("zedtv-wordmark", r#"<svg viewBox="0 0 153.4 23.3"><path fill="currentColor" d="M0.03 22.84V17.41L10.35 12H0V6.32H23.67V11.76L13.6 16.82H23.67V22.84ZM42.15 12.19Q42.09 11.82 41.9 11.48Q41.72 11.14 41.35 10.88Q40.98 10.62 40.37 10.48Q39.75 10.35 38.83 10.35Q37.85 10.35 37.24 10.5Q36.62 10.65 36.25 10.91Q35.89 11.17 35.73 11.5Q35.58 11.82 35.52 12.19ZM53.2 16.58Q53.2 17.16 53.05 17.9Q52.89 18.63 52.4 19.39Q51.91 20.14 50.99 20.84Q50.07 21.55 48.53 22.09Q47 22.62 44.76 22.96Q42.52 23.3 39.39 23.3H38Q34.84 23.3 32.6 22.87Q30.36 22.44 28.86 21.73Q27.35 21.03 26.48 20.12Q25.6 19.22 25.16 18.25Q24.71 17.28 24.59 16.35Q24.47 15.41 24.47 14.64V14.21Q24.47 13.45 24.59 12.52Q24.71 11.6 25.17 10.68Q25.63 9.76 26.51 8.89Q27.38 8.01 28.89 7.34Q30.39 6.66 32.63 6.26Q34.87 5.86 38.04 5.86H39.39Q42.61 5.86 44.9 6.28Q47.18 6.69 48.72 7.4Q50.25 8.1 51.14 9.03Q52.03 9.95 52.49 10.97Q52.95 12 53.08 13.06Q53.2 14.12 53.2 15.07V15.5H35.49Q35.52 15.96 35.69 16.44Q35.86 16.91 36.22 17.31Q36.59 17.71 37.24 17.96Q37.88 18.2 38.89 18.2Q40 18.2 40.63 17.99Q41.26 17.77 41.6 17.48Q41.93 17.19 42.04 16.91Q42.15 16.64 42.18 16.52H53.2ZM71.53 14.27Q71.53 13.81 71.37 13.29Q71.22 12.77 70.85 12.34Q70.48 11.91 69.87 11.62Q69.26 11.33 68.33 11.33H68.21Q67.32 11.33 66.75 11.62Q66.19 11.91 65.85 12.36Q65.51 12.8 65.39 13.32Q65.26 13.84 65.26 14.34V14.49Q65.26 15.04 65.39 15.61Q65.51 16.18 65.85 16.64Q66.19 17.1 66.74 17.41Q67.29 17.71 68.18 17.71H68.3Q69.22 17.71 69.85 17.42Q70.48 17.13 70.85 16.67Q71.22 16.21 71.37 15.64Q71.53 15.07 71.53 14.52ZM82.7 0V22.84H71.53V20.66Q71.25 20.91 70.73 21.3Q70.21 21.7 69.3 22.07Q68.4 22.44 67.09 22.7Q65.79 22.96 63.94 22.96H63.18Q60.6 22.96 58.85 22.26Q57.1 21.55 56.01 20.41Q54.92 19.28 54.44 17.82Q53.97 16.36 53.97 14.89V14.12Q53.97 12.71 54.43 11.3Q54.89 9.88 55.95 8.75Q57.01 7.61 58.73 6.91Q60.44 6.2 62.99 6.2H63.76Q65.57 6.2 66.92 6.43Q68.27 6.66 69.21 6.98Q70.15 7.31 70.7 7.63Q71.25 7.95 71.53 8.14V0ZM94 7.86H84.14V0H115.52V7.86H105.66V22.84H94ZM126.72 22.84 115.86 0H129.09L135.38 14.09L141.33 0H153.43L143.39 22.84Z"/></svg>"#);
/// Its height for its width.
pub const WORDMARK_TALL: f32 = 23.3 / 153.4;
/// How wide it is on a Mac's sidebar, a TV's bar and a phone's header.
pub const WORDMARK_W: [f32; 3] = [120.0, 108.0, 124.0];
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
icon!(NO_SIGNAL, r#"<path d="M5 12.500a10 10 0 0 1 4-2.300M15.500 10.400a10 10 0 0 1 3.500 2.100M2 8.800a15 15 0 0 1 5.300-3M11 4.900a15 15 0 0 1 11 3.900M8.500 16.100a5 5 0 0 1 7 0M3 3l18 18" stroke="currentColor" stroke-width="1.9" fill="none" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12" cy="19.500" r="1.300" fill="currentColor"/>"#);
