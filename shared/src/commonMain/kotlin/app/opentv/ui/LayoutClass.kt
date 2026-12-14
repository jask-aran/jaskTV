/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.ui

import androidx.compose.runtime.staticCompositionLocalOf

/**
 * Which shell the app draws. Decided once at the root and read anywhere via [LocalLayoutClass],
 * so screens branch on one value instead of each re-deriving "am I on a TV?".
 *
 *  - [TV]: d-pad first, ten-foot sizes, side rails. The original OpenTV layout.
 *  - [PHONE]: touch first, portrait browsing, bottom navigation.
 *  - [TABLET]: touch, but wide enough for the side-by-side TV layout to fit.
 */
enum class LayoutClass {
    TV, PHONE, TABLET;

    val isTouch: Boolean get() = this != TV

    /**
     * Every class now uses the jaskTV screens; TV gets the wide (tablet) layout driven by the
     * d-pad. The original OpenTV TV screens remain behind this switch until they are removed.
     */
    val usesJaskShell: Boolean get() = true

    /** Tablet, TV and desktop: header navigation, shelves, side-by-side layouts. */
    val isWide: Boolean get() = this != PHONE
}

val LocalLayoutClass = staticCompositionLocalOf { LayoutClass.TV }
