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

/// The jaskTV wordmark (Druk Wide Super, as outlines), from the desktop app's jask_wordmark.xml.
pub static WORDMARK: Icon = Icon::svg("jasktv-wordmark", r#"<svg viewBox="0 0 136.3 23.3"><path transform="scale(0.025) translate(33 -56)" fill="currentColor" d="M391 231H27V56H391ZM-6 820Q15 820 21.0 814.0Q27 808 27 785V262H391V824Q391 873 380.0 904.5Q369 936 350.5 954.5Q332 973 308.5 980.5Q285 988 260 988H-33V820ZM937 549 821 580Q802 585 792.0 593.5Q782 602 782 618V619Q782 633 794.5 648.0Q807 663 842 663Q889 663 913.0 640.0Q937 617 937 585ZM940 732Q930 741 909.5 754.5Q889 768 857.5 780.5Q826 793 782.0 801.5Q738 810 681 810H675Q607 810 560.5 795.5Q514 781 484.5 757.0Q455 733 442.0 703.0Q429 673 429 642V622Q429 594 438.0 569.5Q447 545 470.0 525.5Q493 506 532.0 493.0Q571 480 631 475L914 452Q929 450 933.5 444.0Q938 438 938 430V429Q938 416 924.0 405.5Q910 395 864 395H862Q832 395 816.0 400.0Q800 405 792.0 412.0Q784 419 782.0 426.5Q780 434 780 439H442V427Q442 409 445.5 388.5Q449 368 462.0 348.0Q475 328 500.0 310.0Q525 292 568.5 278.5Q612 265 676.0 257.0Q740 249 832 249H889Q985 249 1052.5 257.5Q1120 266 1166.0 280.0Q1212 294 1238.0 312.0Q1264 330 1278.0 349.0Q1292 368 1295.5 387.0Q1299 406 1299 422V606Q1299 623 1313 623H1344V800H1031Q989 800 967.0 781.0Q945 762 940 732ZM1740 815Q1654 815 1592.5 806.0Q1531 797 1488.0 781.5Q1445 766 1419.0 746.5Q1393 727 1378.5 705.5Q1364 684 1359.5 663.0Q1355 642 1355 624V616H1722Q1723 634 1735.0 651.0Q1747 668 1782 668H1784Q1816 668 1828.5 657.5Q1841 647 1841 633V632Q1841 615 1826.5 606.0Q1812 597 1767 595L1620 589Q1541 585 1491.0 569.5Q1441 554 1413.0 531.0Q1385 508 1374.5 478.5Q1364 449 1364 418V411Q1364 374 1380.5 343.5Q1397 313 1439.5 291.5Q1482 270 1555.0 258.5Q1628 247 1741 247H1819Q1939 247 2013.5 260.0Q2088 273 2130.0 295.0Q2172 317 2187.0 346.5Q2202 376 2202 409V418H1845Q1845 413 1843.5 406.0Q1842 399 1836.0 393.0Q1830 387 1818.0 382.5Q1806 378 1785 378H1783Q1745 378 1734.0 385.5Q1723 393 1723 407Q1723 413 1726.0 418.5Q1729 424 1737.0 428.5Q1745 433 1760.0 436.0Q1775 439 1798 440L1945 446Q2032 450 2086.0 463.0Q2140 476 2171.0 498.0Q2202 520 2213.0 551.0Q2224 582 2224 622V631Q2224 667 2210.0 700.5Q2196 734 2153.5 759.5Q2111 785 2031.5 800.0Q1952 815 1821 815H1740ZM2259 800V56H2623V457L2742 262H3124L2973 486L3158 800H2758L2623 571V800ZM3488 312H3167V56H4189V312H3868V800H3488ZM4549 800 4195 56H4626L4831 515L5025 56H5419L5092 800Z"/></svg>"#);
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
