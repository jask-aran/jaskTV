/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Window
import androidx.compose.ui.window.WindowPlacement
import androidx.compose.ui.window.application
import androidx.compose.ui.window.rememberWindowState

fun main() = application {
    val window = rememberWindowState(width = 1440.dp, height = 900.dp)
    Window(
        onCloseRequest = ::exitApplication,
        title = "jaskTV",
        state = window,
    ) {
        var playing by remember { mutableStateOf<Playing?>(null) }
        val fullscreen = window.placement == WindowPlacement.Fullscreen
        Box(Modifier.fillMaxSize()) {
            JaskDesktopApp(onPlay = { playing = it })
            playing?.let { p ->
                key(p) {
                    Player(p, fullscreen, onFullscreen = {
                        window.placement = if (fullscreen) WindowPlacement.Floating else WindowPlacement.Fullscreen
                    }) {
                        if (window.placement == WindowPlacement.Fullscreen) window.placement = WindowPlacement.Floating
                        playing = null
                        PlaybackEnded.count++
                    }
                }
            }
        }
    }
}
