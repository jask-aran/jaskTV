/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.foundation.layout.Box
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Window
import androidx.compose.ui.window.WindowPlacement
import androidx.compose.ui.window.application
import androidx.compose.ui.window.rememberWindowState

fun main() = application {
    // Artwork: kept on disk in the app's data folder (1 GB), so posters and heroes seen before load at once on the next
    // run. Decoded pictures live outside the Java heap; 160 MB of them covers a few pages, and the disk copy makes the
    // rest quick to decode again (1 GB here held the process near 800 MB).
    coil3.compose.setSingletonImageLoaderFactory { context ->
        coil3.ImageLoader.Builder(context)
            .diskCache { coil3.disk.DiskCache.Builder().directory(okio.Path.Companion.run { java.io.File(DesktopGraph.home, "image-cache").toOkioPath() })
                .maxSizeBytes(1L shl 30).build() }
            .memoryCache { coil3.memory.MemoryCache.Builder().maxSizeBytes(160L shl 20).build() }
            // TMDB art through the jaskTV server on this PC when it answers: it keeps every image it fetches, so other
            // devices (and a fresh install) get it from the home network. TMDB itself otherwise.
            .components { add(coil3.network.okhttp.OkHttpNetworkFetcherFactory(callFactory = {
                okhttp3.OkHttpClient.Builder().dispatcher(okhttp3.Dispatcher().apply { maxRequests = 32; maxRequestsPerHost = 16 })
                    .addInterceptor { chain ->
                        val request = chain.request()
                        if (request.url.host != "image.tmdb.org") return@addInterceptor chain.proceed(request)
                        val viaServer = request.newBuilder().url("${ServerMedia.BASE}/img${request.url.encodedPath}").build()
                        runCatching { chain.proceed(viaServer) }.getOrNull()?.let { if (it.isSuccessful) return@addInterceptor it else it.close() }
                        chain.proceed(request)
                    }.build()
            })) }
            .build()
    }
    val window = rememberWindowState(width = 1440.dp, height = 900.dp)
    // No Windows title bar: the app's own surface reaches the top, with its window buttons drawn on it (WindowFrame).
    Window(
        onCloseRequest = ::exitApplication,
        title = "jaskTV",
        // The taskbar's icon: the Android launcher's "TV" (the installed exe's is icons/jasktv.ico).
        icon = @Suppress("DEPRECATION") androidx.compose.ui.res.painterResource("jasktv.png"),
        state = window,
        undecorated = true,
        onPreviewKeyEvent = { WavesClock.stir(); false },
    ) {
        System.getenv("JASKTV_FRAMES")?.let { path -> FrameLog(java.io.File(path), System.getProperty("skiko.renderApi") ?: "default") }
        var playing by remember { mutableStateOf<Playing?>(null) }
        val fullscreen = window.placement == WindowPlacement.Fullscreen
        // Laid out for a screen about 1500dp wide; a wider screen scales everything up (to 1.4×), so on a 1440p screen
        // at 100% the layout reads at the size it was drawn for. Fixed from the screen, never the window: resizing the
        // window lays the page out again at the same size.
        val base = LocalDensity.current
        val scale = remember { (java.awt.Toolkit.getDefaultToolkit().screenSize.width / 1500f).coerceIn(1f, 1.4f) }
        CompositionLocalProvider(LocalDensity provides Density(base.density * scale, base.fontScale)) {
        Box(Modifier.fillMaxSize().pointerInput(Unit) {
            // Watches presses and scrolls on their way down (never consuming them) to wake the background.
            awaitPointerEventScope {
                while (true) {
                    val e = awaitPointerEvent(androidx.compose.ui.input.pointer.PointerEventPass.Initial)
                    if (e.type == androidx.compose.ui.input.pointer.PointerEventType.Press || e.type == androidx.compose.ui.input.pointer.PointerEventType.Scroll) WavesClock.stir()
                }
            }
        }) {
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
            // Over the player too, but not in fullscreen.
            if (!fullscreen) WindowFrame(window, onClose = ::exitApplication)
        }
        }
    }
}

/**
 * Diagnostics, only with JASKTV_FRAMES=<file>: every 5 s appends the renderer and the gaps between frames (median,
 * 95th percentile, worst, and how many ran over 20 ms). The waves ask for a frame every vsync, so long gaps are
 * frames that took too long to draw.
 */
@Composable
private fun FrameLog(file: java.io.File, renderer: String) {
    LaunchedEffect(Unit) {
        val gaps = ArrayList<Long>()
        var last = 0L
        var since = 0L
        while (true) withFrameNanos { now ->
            if (last != 0L) gaps += (now - last) / 1000
            last = now
            if (since == 0L) since = now
            if (now - since > 5_000_000_000L && gaps.isNotEmpty()) {
                val sorted = gaps.sorted()
                fun ms(us: Long) = "%.1f".format(us / 1000.0)
                file.appendText("$renderer frames=${sorted.size} p50=${ms(sorted[sorted.size / 2])} p95=${ms(sorted[sorted.size * 95 / 100])} " +
                    "max=${ms(sorted.last())} over20=${sorted.count { it > 20_000 }}\n")
                gaps.clear(); since = now
            }
        }
    }
}
