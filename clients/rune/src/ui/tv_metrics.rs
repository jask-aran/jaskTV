//! TV design tokens: explicit native-resolution metrics for the TV layout, in logical
//! points at the designed 960x540 viewport (1920x1080 physical at density 2, so
//! physical px = 2 x pt). There is no zoom on TV by default: `view` calls `cx.zoom`
//! with the ordinary base zoom (1.0 on Android/TV previews), and an experimental
//! `JASKTV_TV_ZOOM` (0.75..=1.0, debug only) may still scale the whole layer for A/B
//! comparison against these tokens.
//!
//! Derivation: the content tokens below reproduce the physical sizes of the former
//! 0.85 content-zoom preview (old zoomed-space value x 0.85, rounded to the nearest
//! 0.5pt for type and whole points for geometry, with readability floors). The top-bar
//! tokens are the exception: the bar counter-scaled itself (`tv_bar_pt`), so its
//! native values are the original authored values, pixel-identical to that preview.
//! Desktop and phone keep their own values inline at the call sites; nothing here
//! applies off TV.

/// Designed TV logical viewport: 960x540pt over a 1920x1080 physical surface.
pub(crate) const DESIGN_W: f32 = 960.0;
pub(crate) const DESIGN_H: f32 = 540.0;
/// Physical pixels per logical point on the designed TV surface (1920 / 960).
pub(crate) const PHYS_PER_PT: f32 = 2.0;

// ---- top bar (original authored values; pixel-identical to the counter-scaled preview) ----

/// Live TV on a TV is the desktop's own pages, drawn at this size: a week, its games and their numbers fit across. The
/// bar over them keeps its size (`Chrome::unit`).
pub(crate) const LIVE_ZOOM: f32 = 0.8;
pub(crate) const TOPBAR_INSET: f32 = 28.0;
pub(crate) const TOPBAR_TOP_PAD: f32 = 24.0;
pub(crate) const TOPBAR_BAR_H: f32 = 102.0;
/// Height of the bar's control row: total bar height less the top padding (78pt).
pub(crate) const TOPBAR_ROW_H: f32 = TOPBAR_BAR_H - TOPBAR_TOP_PAD;
pub(crate) const TOPBAR_WORDMARK_W: f32 = 120.0;
pub(crate) const TOPBAR_TABS_H: f32 = 56.0;
pub(crate) const TOPBAR_TABS_RADIUS: f32 = 28.0;
pub(crate) const TOPBAR_TABS_PAD: f32 = 4.0;
pub(crate) const TOPBAR_TAB_H: f32 = 48.0;
pub(crate) const TOPBAR_TAB_PX: f32 = 11.0;
pub(crate) const TOPBAR_TAB_GAP: f32 = 7.0;
pub(crate) const TOPBAR_TAB_RADIUS: f32 = 24.0;
pub(crate) const TOPBAR_TAB_ICON: f32 = 20.0;
pub(crate) const TOPBAR_TAB_LABEL: f32 = 16.0;
pub(crate) const TOPBAR_CIRCLE: f32 = 52.0;
pub(crate) const TOPBAR_BUTTON_GAP: f32 = 10.0;
pub(crate) const TOPBAR_BAR_GAP: f32 = 12.0;
pub(crate) const TOPBAR_DL_LABEL: f32 = 12.5;
pub(crate) const TOPBAR_TABS_GAP: f32 = 4.0;
pub(crate) const TOPBAR_DL_GAP: f32 = 3.0;
pub(crate) const TOPBAR_DL_PILL_GAP: f32 = 10.0;
pub(crate) const TOPBAR_DL_PX: f32 = 14.0;
pub(crate) const TOPBAR_DL_RADIUS: f32 = 26.0;
pub(crate) const TOPBAR_DL_ICON: f32 = 22.0;
pub(crate) const TOPBAR_DL_BAR_W: f32 = 84.0;

// ---- page frame / spacing ----

/// Page start inset on TV (the safe inset; also the left edge of the top bar).
pub(crate) const PAGE_INSET: f32 = TOPBAR_INSET;
/// Content inset inside the safe frame (was 16pt at the 0.85 zoom: 13.6pt physical).
pub(crate) const PAGE_CONTENT_INSET: f32 = 14.0;
/// Right page padding on TV: content inset plus the safe inset, symmetric with the left.
pub(crate) const PAGE_RIGHT: f32 = PAGE_CONTENT_INSET + PAGE_INSET;
/// Gap between page sections (was 12pt zoomed).
pub(crate) const GAP_SECTION: f32 = 10.0;
/// Top padding of the Your Content block (was 28pt zoomed).
pub(crate) const SECTION_TOP_PAD: f32 = 24.0;
/// Top padding of the Discovery block (was 96pt zoomed).
pub(crate) const DISCOVERY_TOP_PAD: f32 = 82.0;
/// Page bottom padding (was 48pt zoomed).
pub(crate) const PAGE_BOTTOM_PAD: f32 = 41.0;

// ---- typography (size, weight; physical px = size x 2) ----

/// Destination page title (was 26/700 zoomed: 22.1pt physical).
pub(crate) const PAGE_TITLE: f32 = 22.0;
pub(crate) const PAGE_TITLE_WEIGHT: f32 = 700.0;
/// Shelf/section title (was 17/600 zoomed: 14.45pt physical).
pub(crate) const SECTION_TITLE: f32 = 14.5;
/// Section-title weight (600 on every platform; the TV branch passes it explicitly).
pub(crate) const SECTION_TITLE_WEIGHT: f32 = 600.0;
/// Body text (was 14pt zoomed: 11.9pt physical).
pub(crate) const BODY: f32 = 12.0;
/// Secondary/caption text (was 12pt zoomed: 10.2pt physical).
pub(crate) const CAPTION: f32 = 10.0;
/// Smallest captions (was 11pt zoomed: 9.35pt physical, floored for readability).
pub(crate) const SMALL_CAPTION: f32 = 9.5;
/// Poster badge text (was 11pt zoomed).
pub(crate) const BADGE: f32 = 9.5;
/// Card title under poster art (was 14pt zoomed).
pub(crate) const CARD_TITLE: f32 = 12.0;
/// Card facts line (was 11pt on TV zoomed).
pub(crate) const CARD_FACTS: f32 = 9.5;
/// Continue-watching card title (was 15/600 on TV zoomed: 12.75pt physical).
pub(crate) const CONTINUE_TITLE: f32 = 13.0;
pub(crate) const CONTINUE_TITLE_WEIGHT: f32 = 600.0;
/// Continue-watching facts line (was 12pt zoomed).
pub(crate) const CONTINUE_FACTS: f32 = 10.0;
/// Settings row title (was 16/500 on TV zoomed: 13.6pt physical).
pub(crate) const SETTINGS_TITLE: f32 = 13.5;
pub(crate) const SETTINGS_TITLE_WEIGHT: f32 = 500.0;
/// Settings row subtitle (was 13.5pt on TV zoomed: 11.5pt physical).
pub(crate) const SETTINGS_SUB: f32 = 11.5;
/// Settings section header (was 11pt zoomed).
pub(crate) const SETTINGS_SECTION: f32 = 9.5;
/// Control/chip label (was 15pt on TV zoomed: 12.75pt physical).
pub(crate) const CONTROL_LABEL: f32 = 13.0;
/// Small control label/count (was 13pt on TV zoomed: 11pt physical).
pub(crate) const CONTROL_LABEL_SM: f32 = 11.0;
/// Player title (was 24/700 on TV zoomed: 20.4pt physical).
pub(crate) const PLAYER_TITLE: f32 = 20.5;
pub(crate) const PLAYER_TITLE_WEIGHT: f32 = 700.0;
/// Player series line (was 13pt zoomed).
pub(crate) const PLAYER_SERIES: f32 = 11.0;
/// Player wall clock (was 20pt on TV zoomed: 17pt physical).
pub(crate) const PLAYER_CLOCK: f32 = 17.0;
/// Player "Ends at" line (was 15pt on TV zoomed: 12.75pt physical).
pub(crate) const PLAYER_ENDS: f32 = 13.0;
/// Player transport time text (was 14pt zoomed).
pub(crate) const PLAYER_TIME: f32 = 12.0;
/// Dialog titles (was 20pt zoomed).
pub(crate) const DIALOG_TITLE: f32 = 17.0;
/// Dialog subtitles (was 13.5pt zoomed).
pub(crate) const DIALOG_SUB: f32 = 11.5;
/// Title-page overview on TV (was 14pt/20pt line height, 620pt measure, zoomed).
pub(crate) const OVERVIEW_SIZE: f32 = 12.0;
pub(crate) const OVERVIEW_LH: f32 = 17.0;
pub(crate) const OVERVIEW_W: f32 = 527.0;

// ---- cards, shelves and grids ----

/// Minimum poster width the TV grid targets (was 150pt zoomed: 127.5pt physical).
pub(crate) const POSTER_GRID_MIN: f32 = 128.0;
/// Grid/shelf card gap on TV (was 14pt zoomed: 11.9pt physical).
pub(crate) const CARD_GAP: f32 = 12.0;
/// Hairline kept between a fully grown fixed-rail card's painted edge and its neighbour
/// (see `fixed_rail_grow_cap`): at the cap the grown art stops this far short of the next
/// card instead of touching it. 1pt leaves the default 8% growth untouched on wide cards
/// (264pt: 10.56pt half-growth against the 11pt usable gap).
pub(crate) const CARD_GROW_EDGE_MARGIN: f32 = 1.0;
/// Wide (16:9) discovery card width (was 310pt zoomed: 263.5pt physical).
pub(crate) const WIDE_CARD_W: f32 = 264.0;
/// Continue-watching card: fraction of the available width (was 0.34 zoomed, so the
/// physical fraction at the preview scale is 0.34 x 0.85), with preview-physical clamps
/// (was 240..360pt zoomed).
pub(crate) const CONTINUE_FRAC: f32 = 0.289;
pub(crate) const CONTINUE_MIN_W: f32 = 204.0;
pub(crate) const CONTINUE_MAX_W: f32 = 306.0;
/// Watchlist poster width: available / 5.18 clamped (was /4.4 clamped 105..136 zoomed).
pub(crate) const WATCHLIST_DIV: f32 = 5.18;
pub(crate) const WATCHLIST_MIN_W: f32 = 89.0;
pub(crate) const WATCHLIST_MAX_W: f32 = 116.0;
/// Shelf poster width from the watchlist width (was +10pt capped at 146pt zoomed).
pub(crate) const SHELF_POSTER_EXTRA: f32 = 9.0;
pub(crate) const SHELF_POSTER_MAX: f32 = 124.0;
/// Personal-collection grid card target/cap (was 280pt min / 340pt max zoomed).
pub(crate) const COLLECTION_MIN_W: f32 = 238.0;
pub(crate) const COLLECTION_MAX_W: f32 = 289.0;
/// Continue pair form (was 280pt episode cap, 110pt height floor, 12pt gap, zoomed).
pub(crate) const PAIR_EP_MAX_W: f32 = 238.0;
pub(crate) const PAIR_H_FLOOR: f32 = 94.0;
pub(crate) const PAIR_GAP: f32 = 10.0;
/// Card corner radii on TV (was 10pt wide / 8pt poster zoomed).
pub(crate) const CARD_RADIUS_WIDE: f32 = 8.5;
pub(crate) const CARD_RADIUS: f32 = 7.0;
/// Art-height floors on TV (was 124pt continue / 110pt wide zoomed).
pub(crate) const CARD_H_FLOOR_CONTINUE: f32 = 105.0;
pub(crate) const CARD_H_FLOOR_WIDE: f32 = 94.0;
/// Caption block heights reserved in a card slot (was 116pt wide / 96pt poster zoomed).
pub(crate) const CARD_CAPTION_WIDE_H: f32 = 99.0;
pub(crate) const CARD_CAPTION_H: f32 = 82.0;
/// Badge circles on poster art (was 20/22/24pt zoomed).
pub(crate) const BADGE_CIRCLE: f32 = 17.0;
pub(crate) const BADGE_CIRCLE_DL: f32 = 19.0;
pub(crate) const BADGE_CIRCLE_RANK: f32 = 20.5;
/// Poster quality/network pill: compact on every layout (was 17/8.5 TV, 20/10 elsewhere).
pub(crate) const PILL_H: f32 = 12.5;
pub(crate) const PILL_MARK_H: f32 = 5.75;
pub(crate) const PILL_PX: f32 = 3.5;
pub(crate) const PILL_GAP: f32 = 2.5;
pub(crate) const PILL_RADIUS: f32 = 6.25;
pub(crate) const PILL_LOGO_MAX_W: f32 = 20.0;
/// Watchlist star button on a card (was 26pt zoomed).
pub(crate) const CARD_STAR: f32 = 22.0;

// ---- hero / title-page backdrops ----

/// Home hero height: fraction of the window height (was 0.65 at the preview scale).
pub(crate) const HERO_H_FRAC: f32 = 0.5525;
/// Home hero height floor (was 280pt zoomed).
pub(crate) const HERO_MIN_H: f32 = 238.0;
/// Home hero height cap as a fraction of the window width (was 9/16 at preview scale).
pub(crate) const HERO_W_FRAC: f32 = 0.478125;
pub(crate) const HERO_LOGO_MAX_W: f32 = 374.0;
pub(crate) const HERO_LOGO_H: f32 = 110.0;
pub(crate) const HERO_TEXT_MAX_W: f32 = 510.0;
/// Title hero height (was 0.62 of height, capped at 0.72 of the 16:9 width, zoomed).
pub(crate) const TITLE_HERO_FRAC: f32 = 0.527;
pub(crate) const TITLE_HERO_MIN_H: f32 = 323.0;
pub(crate) const TITLE_HERO_W_FRAC: f32 = 0.478;
pub(crate) const TITLE_TEXT_MAX_W: f32 = 782.0;
pub(crate) const TITLE_LOGO_MAX_W: f32 = 366.0;
pub(crate) const TITLE_LOGO_H_COMPACT: f32 = 66.0;
pub(crate) const TITLE_LOGO_H: f32 = 107.0;
/// Title-page actions row width cap (was 980pt zoomed).
pub(crate) const TITLE_ACTIONS_MAX_W: f32 = 833.0;
/// Home hero Details pill (was 52pt tall, 22pt icon, on TV zoomed).
pub(crate) const HERO_PILL_H: f32 = 44.0;
pub(crate) const HERO_PILL_RADIUS: f32 = 22.0;
pub(crate) const HERO_PILL_ICON: f32 = 19.0;
/// Hero prev/next arrow circles (was 50pt on TV zoomed).
pub(crate) const HERO_ARROW: f32 = 43.0;
/// Title-page action pills (was 48pt tall, 24pt radius, zoomed) and the Play
/// pill's width (was 310pt zoomed).
pub(crate) const TITLE_PILL_H: f32 = 41.0;
pub(crate) const TITLE_PILL_RADIUS: f32 = 20.0;
pub(crate) const TITLE_PLAY_W: f32 = 264.0;
/// Source/episode sheets compact below this window height (was 560pt at the
/// preview scale: 476pt physical); at the designed 540 the sheets keep their
/// centred-dialog layout exactly as the zoomed preview did.
pub(crate) const SHEET_SHORT_H: f32 = 476.0;

// ---- controls (chips, buttons, segmented, toggles, menus, sheets) ----

/// Filter chip height/padding/label (was 48/18/15pt on TV zoomed).
pub(crate) const CHIP_H: f32 = 41.0;
pub(crate) const CHIP_PX: f32 = 15.0;
pub(crate) const CHIP_LABEL: f32 = 13.0;
/// View-all / See-all pill (was 36pt tall, 11pt label, on TV zoomed).
pub(crate) const VIEW_ALL_H: f32 = 31.0;
pub(crate) const VIEW_ALL_LABEL: f32 = 9.5;
/// Dropdown button (was 48pt tall on TV zoomed) and its menu (was +36pt wide,
/// 460pt max height, 48pt rows, zoomed).
pub(crate) const DROPDOWN_H: f32 = 41.0;
pub(crate) const MENU_EXTRA_W: f32 = 31.0;
pub(crate) const MENU_MAX_H: f32 = 391.0;
pub(crate) const MENU_ROW_H: f32 = 41.0;
/// Segmented chip (was 40pt tall, 14pt label, on TV zoomed).
pub(crate) const SEG_CHIP_H: f32 = 34.0;
pub(crate) const SEG_CHIP_PX: f32 = 12.0;
pub(crate) const SEG_CHIP_GAP: f32 = 7.0;
pub(crate) const SEG_LABEL: f32 = 12.0;
/// Settings toggle outer hit size (was 56x48pt zoomed).
pub(crate) const TOGGLE_OUTER_W: f32 = 48.0;
pub(crate) const TOGGLE_OUTER_H: f32 = 41.0;
/// Settings toggle track/knob (was 44x26pt track, 20pt knob, zoomed).
pub(crate) const TOGGLE_TRACK_W: f32 = 37.0;
pub(crate) const TOGGLE_TRACK_H: f32 = 22.0;
pub(crate) const TOGGLE_KNOB: f32 = 17.0;
/// Filter-toggle switch (was 38x22pt track, 18pt knob, on TV zoomed).
pub(crate) const FILTER_TOGGLE_W: f32 = 32.0;
pub(crate) const FILTER_TOGGLE_H: f32 = 19.0;
pub(crate) const FILTER_TOGGLE_KNOB: f32 = 15.0;
/// Settings button (was 46pt tall, 15pt label, on TV zoomed).
pub(crate) const SETTINGS_BUTTON_H: f32 = 39.0;
pub(crate) const SETTINGS_BUTTON_LABEL: f32 = 13.0;
/// Settings row minimum height (was 68pt on TV zoomed).
pub(crate) const SETTINGS_ROW_MIN_H: f32 = 58.0;
/// Settings column width cap, physical (Compose's 720dp column at native scale)
/// and floor (was 260pt zoomed).
pub(crate) const SETTINGS_COL_MAX_W: f32 = 720.0;
pub(crate) const SETTINGS_COL_MIN_W: f32 = 221.0;
/// Source-sheet chips/rows (was 44pt tall on TV zoomed) and their close circle.
pub(crate) const SHEET_CHIP_H: f32 = 37.0;
/// Season-download start button (was 48pt tall, 20pt padding, on TV zoomed).
pub(crate) const SHEET_BTN_H: f32 = 41.0;
pub(crate) const SHEET_BTN_PX: f32 = 17.0;
pub(crate) const SHEET_CLOSE: f32 = 37.0;
/// Episode tile Sources button (was 44pt tall on TV zoomed).
pub(crate) const EP_SOURCE_H: f32 = 37.0;
/// TV search field height (was SEARCH_H 42pt zoomed).
pub(crate) const SEARCH_H: f32 = 36.0;
/// Back circles on title/collection pages (was 50pt on TV zoomed).
pub(crate) const BACK_CIRCLE: f32 = 43.0;

// ---- player ----

/// Transport button size and row gap on TV (was 48/6pt zoomed).
pub(crate) const PLAYER_BTN: f32 = 41.0;
pub(crate) const PLAYER_GAP: f32 = 5.0;
/// Below this usable bar width the TV row drops its secondary controls
/// (was 560pt at the preview scale); narrow-tier button/gap (was 36/4pt zoomed).
pub(crate) const PLAYER_NARROW_W: f32 = 476.0;
pub(crate) const PLAYER_BTN_SM: f32 = 31.0;
pub(crate) const PLAYER_GAP_SM: f32 = 3.5;
/// Player side inset on TV (was 48pt zoomed).
pub(crate) const PLAYER_PAD_X: f32 = 41.0;
/// Bottom padding under the transport row on TV (was 36pt zoomed).
pub(crate) const PLAYER_BOTTOM_PAD: f32 = 31.0;
/// Seek row height (was 44pt on TV zoomed) and its knob (was 16pt zoomed).
pub(crate) const PLAYER_SEEK_H: f32 = 37.0;
pub(crate) const PLAYER_KNOB: f32 = 14.0;
/// Player top band height (was 150pt on TV zoomed).
pub(crate) const PLAYER_TOP_H: f32 = 128.0;
/// Volume slider on TV (was 104x44pt zoomed).
pub(crate) const PLAYER_VOLUME_W: f32 = 88.0;
pub(crate) const PLAYER_VOLUME_H: f32 = 37.0;
/// Play/Pause pill label/icon (was 16/26pt on TV zoomed).
pub(crate) const PLAYER_PILL_LABEL: f32 = 13.5;
pub(crate) const PLAYER_PILL_ICON: f32 = 22.0;
/// Speed menu width (was 190pt on TV zoomed).
pub(crate) const PLAYER_MENU_W: f32 = 162.0;
/// Stream-info panel (was 660pt max width, 280pt left column, 44pt close, zoomed).
pub(crate) const STATS_MAX_W: f32 = 561.0;
pub(crate) const STATS_MIN_W: f32 = 272.0;
pub(crate) const STATS_LEFT_W: f32 = 238.0;
pub(crate) const STATS_CLOSE: f32 = 37.0;
/// Tracks panel columns (was 260pt column, 198pt words, zoomed).
pub(crate) const TRACKS_COL_W: f32 = 221.0;
pub(crate) const TRACKS_WORDS_W: f32 = 168.0;

// ---- dialogs: keyboard, context menu, downloads, devices, live guide ----

/// On-screen keyboard key height (was 52pt zoomed) and panel width clamp
/// (was 520..700pt zoomed) / key width clamp (was 30..52pt zoomed).
pub(crate) const KB_H: f32 = 44.0;
pub(crate) const KB_PANEL_MIN_W: f32 = 442.0;
pub(crate) const KB_PANEL_MAX_W: f32 = 595.0;
pub(crate) const KB_KEY_MIN_W: f32 = 26.0;
pub(crate) const KB_KEY_MAX_W: f32 = 44.0;
pub(crate) const KB_FIELD_H: f32 = 48.0;
pub(crate) const KB_TOGGLE_H: f32 = 41.0;
/// Keyboard key/field/action labels (was 18/15/16pt zoomed).
pub(crate) const KB_KEY_LABEL: f32 = 15.5;
pub(crate) const KB_ACTION_LABEL: f32 = 13.0;
pub(crate) const KB_DONE_LABEL: f32 = 13.5;
/// Context-menu panel clamp and row height (was 520pt / 56pt zoomed).
pub(crate) const CTX_PANEL_MIN_W: f32 = 238.0;
pub(crate) const CTX_PANEL_MAX_W: f32 = 442.0;
pub(crate) const CTX_ROW_H: f32 = 48.0;
pub(crate) const CTX_LABEL: f32 = 13.5;
/// Hold-for-options label (was 12.5pt zoomed).
pub(crate) const HOLD_LABEL: f32 = 11.0;
/// Hold-for-options pill (was 44pt tall, 26pt ring, zoomed).
pub(crate) const HOLD_PILL_H: f32 = 37.0;
pub(crate) const HOLD_RING: f32 = 22.0;
/// Downloads popover on TV (was 420pt wide, 48pt actions, zoomed).
pub(crate) const DOWNLOADS_W: f32 = 357.0;
pub(crate) const DL_ACT_H: f32 = 41.0;
pub(crate) const DL_CLOSE: f32 = 41.0;
pub(crate) const DL_POSTER_W: f32 = 31.0;
pub(crate) const DL_POSTER_H: f32 = 46.0;
pub(crate) const DL_LIST_MAX_H: f32 = 255.0;
/// Devices sheet panel width cap (was 560pt zoomed).
pub(crate) const DEVICES_PANEL_MAX_W: f32 = 476.0;
/// Live guide row/tile (was 72/210pt zoomed) and timeline scale (was 5pt/min zoomed).
pub(crate) const LIVE_ROW_H: f32 = 61.0;
pub(crate) const LIVE_TILE_W: f32 = 179.0;
pub(crate) const LIVE_SCALE: f32 = 4.25;

// ---- welcome / sign-in (short-viewport thresholds were tested at preview scale) ----

/// Viewport height below which the welcome/sign-in pages compact
/// (was 620pt at the preview scale: 527pt physical).
pub(crate) const SHORT_PAGE_H: f32 = 527.0;
pub(crate) const WELCOME_CHOICE_H_SHORT: f32 = 48.0;
pub(crate) const WELCOME_CHOICE_H: f32 = 54.0;
pub(crate) const WELCOME_COL_MAX_W: f32 = 374.0;
pub(crate) const SIGNIN_TEXT_MAX_W: f32 = 510.0;
pub(crate) const SIGNIN_QR_LARGE: f32 = 170.0;
pub(crate) const SIGNIN_QR: f32 = 136.0;
pub(crate) const SIGNIN_QR_SMALL: f32 = 119.0;

// ---- pure layout math (native points; covered by the tests below) ----

/// Poster-grid columns and card width for a native usable width: nearest whole
/// column at the target poster width, filled edge to edge.
pub(crate) fn grid_columns(usable: f32) -> (usize, f32) {
    let cols = (((usable + CARD_GAP) / (POSTER_GRID_MIN + CARD_GAP)).round().max(1.0)) as usize;
    let width = (((usable - (cols - 1) as f32 * CARD_GAP) / cols as f32) - 0.5).floor().max(1.0);
    (cols, width)
}

/// Continue-watching collection grid: columns/width for a native usable width.
pub(crate) fn collection_columns(usable: f32) -> (usize, f32) {
    let cols = (((usable + CARD_GAP) / (COLLECTION_MIN_W + CARD_GAP)).round().max(1.0)) as usize;
    let width = (((usable - (cols - 1) as f32 * CARD_GAP) / cols as f32).floor()).min(COLLECTION_MAX_W).max(1.0);
    (cols, width)
}

/// Continue-watching card width for a native available width.
pub(crate) fn continue_width(available: f32) -> f32 {
    (available * CONTINUE_FRAC).clamp(CONTINUE_MIN_W, CONTINUE_MAX_W).min(available.max(0.0))
}

/// Watchlist poster width for a native available width.
pub(crate) fn watchlist_width(available: f32) -> f32 {
    (available / WATCHLIST_DIV).clamp(WATCHLIST_MIN_W, WATCHLIST_MAX_W)
}

/// Largest paint growth a card of `width` may take on a fixed TV rail: the centre scale
/// overhangs each side by `width * (growth - 1) / 2` and the ungrown slot reserves no pad,
/// so the overhang must fit inside the inter-card gap minus `CARD_GROW_EDGE_MARGIN`.
/// Poster widths (<=124pt shelf, ~135pt grid) stay above the 15% selector maximum and never
/// cap; wide/Continue cards cap only where the grown paint would reach their neighbour.
/// A degenerate width never caps (`INFINITY`): the caller keeps its requested growth.
pub(crate) fn fixed_rail_grow_cap(width: f32) -> f32 {
    if !(width.is_finite() && width > 0.0) { return f32::INFINITY; }
    let usable_gap = (CARD_GAP - CARD_GROW_EDGE_MARGIN).max(0.0);
    1.0 + 2.0 * usable_gap / width
}

/// Largest paint growth on a fixed TV rail when corner badges hang `overhang`
/// points outside the art on each side (rank circle left, quality/network pill
/// right; 6pt in `media_card`): the centre scale multiplies the badge's offset
/// from the card centre too, so a side's cap is
/// `(width/2 + gap - CARD_GROW_EDGE_MARGIN) / (width/2 + overhang)` and the
/// card's cap is the tighter side, floored at 1 (no growth — a badge whose
/// overhang already exceeds the usable gap simply never grows). With zero
/// overhangs and `CARD_GAP` on both sides this is exactly
/// [`fixed_rail_grow_cap`]. `left_gap`/`right_gap` are the distances from this
/// card's art edge to its neighbour's art edge on each side (the shelf
/// `CARD_GAP`, or `PAIR_GAP` on a Continue pair's inner side). A degenerate
/// width never caps (`INFINITY`), matching `fixed_rail_grow_cap`.
pub(crate) fn badge_aware_grow_cap(width: f32, left_overhang: f32, right_overhang: f32, left_gap: f32, right_gap: f32) -> f32 {
    if !(width.is_finite() && width > 0.0) { return f32::INFINITY; }
    let half = width / 2.0;
    let side = |overhang: f32, gap: f32| {
        let overhang = if overhang.is_finite() { overhang.max(0.0) } else { 0.0 };
        let gap = if gap.is_finite() { gap.max(0.0) } else { CARD_GAP };
        (half + (gap - CARD_GROW_EDGE_MARGIN).max(0.0)) / (half + overhang)
    };
    side(left_overhang, left_gap).min(side(right_overhang, right_gap)).max(1.0)
}

/// Home hero height for a native window size.
pub(crate) fn hero_height(w: f32, h: f32) -> f32 {
    (h * HERO_H_FRAC).clamp(HERO_MIN_H, (w * HERO_W_FRAC).max(HERO_MIN_H))
}

/// Title-page hero height for a native window size.
pub(crate) fn title_hero_height(w: f32, h: f32) -> f32 {
    (h * TITLE_HERO_FRAC).clamp(TITLE_HERO_MIN_H, (w * TITLE_HERO_W_FRAC).max(TITLE_HERO_MIN_H))
}

/// Settings column width for a native window width between its insets
/// (Compose's 720dp column target at native scale).
pub(crate) fn settings_column(w: f32, pad: f32, right: f32) -> f32 {
    (w - pad - right).clamp(SETTINGS_COL_MIN_W, SETTINGS_COL_MAX_W)
}

/// The experimental debug TV zoom (`JASKTV_TV_ZOOM` env, forwarded from the
/// `debug.jasktv.tvzoom` Android property): only an explicit numeric value in
/// 0.75..=1.0 is honoured; unset, malformed or out-of-range reads native (1.0).
pub(crate) fn debug_zoom_value(raw: &str) -> Option<f32> {
    let v: f32 = raw.trim().parse().ok()?;
    (0.75..=1.0).contains(&v).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_viewport_is_native_960_by_540() {
        assert_eq!((DESIGN_W, DESIGN_H), (960.0, 540.0));
        assert_eq!(DESIGN_W * PHYS_PER_PT, 1920.0);
        assert_eq!(DESIGN_H * PHYS_PER_PT, 1080.0);
    }

    #[test]
    fn topbar_tokens_are_the_original_physical_sizes() {
        // The counter-scaled preview drew these exact sizes: at density 2 the
        // wordmark is 240px, the tabs pill 112px tall, circles 104px.
        assert_eq!(TOPBAR_WORDMARK_W * PHYS_PER_PT, 240.0);
        assert_eq!(TOPBAR_TABS_H * PHYS_PER_PT, 112.0);
        assert_eq!(TOPBAR_TAB_LABEL * PHYS_PER_PT, 32.0);
        assert_eq!(TOPBAR_CIRCLE * PHYS_PER_PT, 104.0);
        assert_eq!(TOPBAR_ROW_H, 78.0);
        assert_eq!(TOPBAR_BAR_H, TOPBAR_TOP_PAD + TOPBAR_ROW_H);
    }

    #[test]
    fn type_tokens_stay_readable_at_native_density() {
        // Smallest text is the 9.5pt badge/caption floor: 19 physical px.
        for size in [BADGE, SMALL_CAPTION, CARD_FACTS, VIEW_ALL_LABEL, SETTINGS_SECTION] {
            assert!(size >= 9.0, "token {size}pt below the readability floor");
            assert!(size * PHYS_PER_PT >= 18.0);
        }
        // The hierarchy the tokens reproduce (preview-physical pt at density 2).
        assert_eq!(SECTION_TITLE * PHYS_PER_PT, 29.0);
        assert_eq!(PAGE_TITLE * PHYS_PER_PT, 44.0);
        assert_eq!(BODY * PHYS_PER_PT, 24.0);
        assert_eq!(CONTINUE_TITLE * PHYS_PER_PT, 26.0);
        assert_eq!(SETTINGS_TITLE * PHYS_PER_PT, 27.0);
    }

    #[test]
    fn grid_columns_at_the_designed_viewport() {
        // 960pt window less page_start (28) and the two 14pt grid insets the
        // caller budgets for, with the TV right-pad reserve already removed:
        // usable = 876pt -> 6 columns of 135pt (the preview's 161pt zoomed).
        let (cols, width) = grid_columns(876.0);
        assert_eq!(cols, 6);
        assert_eq!(width, 135.0);
        // Narrower windows shrink the count, never below one column.
        assert_eq!(grid_columns(300.0).0, 2);
        assert_eq!(grid_columns(120.0).0, 1);
    }

    #[test]
    fn collection_columns_at_the_designed_viewport() {
        // 864pt usable -> 4 continue cards of 207pt (preview: 246pt zoomed).
        let (cols, width) = collection_columns(864.0);
        assert_eq!(cols, 4);
        assert_eq!(width, 207.0);
    }

    #[test]
    fn fluid_widths_match_the_preview_at_960() {
        // Available width inside the TV frame at 960: 960 - 28 - 14 - 42 = 876.
        let available = DESIGN_W - PAGE_INSET - PAGE_CONTENT_INSET - PAGE_RIGHT;
        assert_eq!(available, 876.0);
        // Continue card: 253pt native (preview 296pt zoomed x 0.85 = 252pt).
        assert!((continue_width(available) - 253.0).abs() < 0.5);
        // Watchlist poster at its cap: 116pt (preview 136pt zoomed).
        assert_eq!(watchlist_width(available), WATCHLIST_MAX_W);
        assert_eq!(WIDE_CARD_W, 264.0);
    }

    #[test]
    fn hero_and_title_heights_at_960_by_540() {
        // Home hero: 298pt (preview 351pt zoomed); title hero at its 323pt floor.
        assert!((hero_height(DESIGN_W, DESIGN_H) - 298.5).abs() < 0.5);
        assert_eq!(title_hero_height(DESIGN_W, DESIGN_H), TITLE_HERO_MIN_H);
        // Settings column reaches Compose's 720dp target inside the TV frame.
        assert_eq!(settings_column(DESIGN_W, PAGE_INSET + PAGE_CONTENT_INSET, PAGE_RIGHT), 720.0);
    }

    #[test]
    fn debug_zoom_allowlist() {
        assert_eq!(debug_zoom_value("0.85"), Some(0.85));
        assert_eq!(debug_zoom_value("1.0"), Some(1.0));
        assert_eq!(debug_zoom_value("0.75"), Some(0.75));
        assert_eq!(debug_zoom_value(" 0.9 "), Some(0.9));
        assert_eq!(debug_zoom_value("0.74"), None);
        assert_eq!(debug_zoom_value("1.1"), None);
        assert_eq!(debug_zoom_value("0"), None);
        assert_eq!(debug_zoom_value("abc"), None);
        assert_eq!(debug_zoom_value(""), None);
    }

    #[test]
    fn fixed_rail_grow_cap_spares_posters_and_bounds_wide_cards() {
        // Poster widths never cap, even at the 15% selector maximum.
        for w in [WATCHLIST_MAX_W, SHELF_POSTER_MAX, 135.0] {
            assert!(fixed_rail_grow_cap(w) > 1.15, "poster width {w} must never cap");
        }
        // Wide discovery card: the default 8% fits inside the gap; higher steps cap where
        // the grown paint would reach the neighbouring card (11pt of the 12pt gap).
        let wide_cap = fixed_rail_grow_cap(WIDE_CARD_W);
        assert!(wide_cap > 1.08 && wide_cap < 1.10);
        let overhang = WIDE_CARD_W * (wide_cap - 1.0) * 0.5;
        assert!((overhang - (CARD_GAP - CARD_GROW_EDGE_MARGIN)).abs() < 0.01);
        // Continue card at its width cap: today's default 8% already overhangs the 12pt
        // gap there (12.24pt), so the cap sits just below 8%; at the designed-viewport
        // width (253pt) the default fits again.
        let cont_cap = fixed_rail_grow_cap(CONTINUE_MAX_W);
        assert!(cont_cap < 1.08 && cont_cap > 1.07);
        assert!(fixed_rail_grow_cap(253.0) > 1.08);
        // Degenerate widths never cap.
        assert!(fixed_rail_grow_cap(0.0).is_infinite());
        assert!(fixed_rail_grow_cap(-1.0).is_infinite());
        assert!(fixed_rail_grow_cap(f32::NAN).is_infinite());
        assert!(fixed_rail_grow_cap(f32::INFINITY).is_infinite());
    }

    #[test]
    fn badge_aware_cap_keeps_scaled_badges_inside_the_gap() {
        // Painted extension of a scaled badge edge past the ungrown art edge, per side.
        let ext = |width: f32, overhang: f32, cap: f32| (width / 2.0 + overhang) * cap - width / 2.0;
        let usable = CARD_GAP - CARD_GROW_EDGE_MARGIN;
        // No badges: identical to the art-only cap.
        assert!((badge_aware_grow_cap(WIDE_CARD_W, 0.0, 0.0, CARD_GAP, CARD_GAP) - fixed_rail_grow_cap(WIDE_CARD_W)).abs() < 0.001);
        // Wide card: rank-less (left overhang 0), quality pill right (6pt). At the cap
        // the pill stops exactly at the usable gap — at the default 8% growth it would
        // paint ~17pt past the art edge, 5pt over the neighbour across the 12pt gap.
        let wide = badge_aware_grow_cap(WIDE_CARD_W, 0.0, 6.0, CARD_GAP, CARD_GAP);
        assert!(wide > 1.03 && wide < 1.04, "wide badge cap {wide}");
        assert!((ext(WIDE_CARD_W, 6.0, wide) - usable).abs() < 0.01);
        assert!(ext(WIDE_CARD_W, 6.0, 1.08) > CARD_GAP);
        // Poster: badges both sides. The default 8% now caps a hair (7.4%) so the
        // scaled badges stop at the usable gap instead of 11.4pt into the 12pt gap.
        let poster = badge_aware_grow_cap(SHELF_POSTER_MAX, 6.0, 6.0, CARD_GAP, CARD_GAP);
        assert!(poster > 1.07 && poster < 1.08, "poster badge cap {poster}");
        assert!(ext(SHELF_POSTER_MAX, 6.0, poster) <= usable + 0.01);
        // Continue pair inner gap (10pt): the poster half's pill is bounded by the
        // pair gap on its right; the episode half's art by the pair gap on its left
        // (its pill faces the 12pt shelf gap).
        let pair_poster = badge_aware_grow_cap(110.0, 0.0, 6.0, CARD_GAP, PAIR_GAP);
        assert!(ext(110.0, 6.0, pair_poster) <= PAIR_GAP - CARD_GROW_EDGE_MARGIN + 0.01);
        let pair_episode = badge_aware_grow_cap(186.0, 0.0, 6.0, PAIR_GAP, CARD_GAP);
        assert!(ext(186.0, 6.0, pair_episode) <= usable + 0.01);
        assert!(ext(186.0, 0.0, pair_episode) <= PAIR_GAP - CARD_GROW_EDGE_MARGIN + 0.01);
        // An overhang wider than the usable gap never shrinks the card below 1.
        assert_eq!(badge_aware_grow_cap(100.0, 30.0, 30.0, CARD_GAP, CARD_GAP), 1.0);
        // Degenerate widths never cap.
        assert!(badge_aware_grow_cap(0.0, 6.0, 6.0, CARD_GAP, CARD_GAP).is_infinite());
        assert!(badge_aware_grow_cap(f32::NAN, 6.0, 6.0, CARD_GAP, CARD_GAP).is_infinite());
    }
}
