/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Window
import androidx.compose.ui.window.application
import androidx.compose.ui.window.rememberWindowState
import androidx.compose.ui.window.WindowPlacement
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.*
import androidx.compose.ui.input.pointer.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import app.opentv.data.model.PlaybackPosition
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import app.opentv.desktop.mpv.MpvPlayerEngineFactory
import app.opentv.player.PlaybackRequest
import app.opentv.player.PlaybackState
import app.opentv.player.VideoScale
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel

fun main() = application {
    val window = rememberWindowState(width = 1440.dp, height = 900.dp)
    Window(
        onCloseRequest = ::exitApplication,
        title = "jaskTV",
        state = window,
    ) {
        var playing by remember { mutableStateOf<Playing?>(null) }
        Box(Modifier.fillMaxSize()) {
            JaskDesktopApp(onPlay = { url, title, key -> playing = Playing(url, title, key) })
            playing?.let { p ->
                key(p) {
                    Player(p, onFullscreen = {
                        window.placement = if (window.placement == WindowPlacement.Fullscreen) WindowPlacement.Floating else WindowPlacement.Fullscreen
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

/** A blank pointer for while the controls are hidden (the default one where there is no screen). */
private val HiddenPointer: PointerIcon by lazy {
    runCatching {
        PointerIcon(java.awt.Toolkit.getDefaultToolkit().createCustomCursor(
            java.awt.image.BufferedImage(1, 1, java.awt.image.BufferedImage.TYPE_INT_ARGB), java.awt.Point(0, 0), "none"))
    }.getOrDefault(PointerIcon.Default)
}

internal data class Playing(val url: String, val title: String, val key: String?)

private fun clock(ms: Long): String {
    val s = (ms / 1000).coerceAtLeast(0)
    return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
}

/**
 * Full-window libmpv playback over the app. Controls fade after 3 s without the mouse moving.
 * Keys: Space or K play/pause, ←/→ 10 s, J/L 30 s, F fullscreen, Esc back. Resumes where you left
 * off (positions saved every 5 s under [Playing.key], the same table the Library's Continue watching reads).
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun Player(p: Playing, onFullscreen: () -> Unit, onClose: () -> Unit) {
    val scope = remember { CoroutineScope(SupervisorJob() + Dispatchers.IO) }
    val engine = remember { runCatching { MpvPlayerEngineFactory().create(scope) } }
    val e = engine.getOrNull()
    val positions = remember { DesktopGraph.database.positions() }
    fun save() {
        val e2 = e ?: return
        val key = p.key ?: return
        val pos = e2.positionMillis; val dur = e2.durationMillis
        if (dur <= 0 || pos < 5_000) return
        kotlinx.coroutines.runBlocking(Dispatchers.IO) {
            positions.upsert(PlaybackPosition(1L, key, pos, dur, System.currentTimeMillis()))
        }
    }
    DisposableEffect(e) {
        e?.play(PlaybackRequest(url = p.url, title = p.title, userAgent = "OpenTV/0.1 (Android)", isLive = false), debounce = false)
        onDispose { runCatching { save() }; e?.release(); scope.cancel() }
    }
    // Resume once the length is known; then save every 5 s.
    LaunchedEffect(e) {
        val e2 = e ?: return@LaunchedEffect
        val saved = p.key?.let { k -> withContext(Dispatchers.IO) { positions.get(1L, k) } }
        while (e2.durationMillis <= 0) delay(200)
        if (saved != null && !saved.isFinished && saved.positionMillis > 30_000) e2.seekTo(saved.positionMillis - 3_000)
        while (true) { delay(5_000); withContext(Dispatchers.IO) { runCatching { save() } } }
    }
    val state = e?.state?.collectAsState()?.value
    val status = e?.status?.collectAsState()?.value
    var position by remember { mutableStateOf(0L) }
    var duration by remember { mutableStateOf(0L) }
    var scrub by remember { mutableStateOf<Float?>(null) }
    LaunchedEffect(e) { while (true) { e?.let { position = it.positionMillis; duration = it.durationMillis }; delay(250) } }
    var lastMove by remember { mutableStateOf(System.currentTimeMillis()) }
    var now by remember { mutableStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) { while (true) { delay(250); now = System.currentTimeMillis() } }
    val playingNow = status?.isPlaying == true
    val shown = !playingNow || scrub != null || now - lastMove < 3_000
    val alpha by animateFloatAsState(if (shown) 1f else 0f, tween(250))
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    fun poke() { lastMove = System.currentTimeMillis() }
    Box(Modifier.fillMaxSize().background(Color.Black)
        .pointerHoverIcon(if (shown) PointerIcon.Default else HiddenPointer)
        .onPointerEvent(PointerEventType.Move) { poke() }
        .focusRequester(focus).focusable()
        .onPreviewKeyEvent { k ->
            if (k.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
            poke()
            when (k.key) {
                Key.Spacebar, Key.K -> { e?.setPlaying(!playingNow); true }
                Key.DirectionLeft -> { e?.seekBy(-10_000); true }
                Key.DirectionRight -> { e?.seekBy(10_000); true }
                Key.J -> { e?.seekBy(-30_000); true }
                Key.L -> { e?.seekBy(30_000); true }
                Key.F -> { onFullscreen(); true }
                Key.Escape, Key.Backspace -> { onClose(); true }
                else -> false
            }
        }) {
        e?.surface?.Content(Modifier.fillMaxSize(), VideoScale.FIT, transparent = false)
        // A click on the picture plays or pauses; a double click goes fullscreen.
        Box(Modifier.fillMaxSize().pointerInput(e) {
            detectTapGestures(onTap = { poke(); e?.setPlaying(!playingNow) }, onDoubleTap = { onFullscreen() })
        })
        val busy = state is PlaybackState.Buffering || (e != null && duration <= 0 && state !is PlaybackState.Error)
        if (busy) CircularProgressIndicator(Modifier.align(Alignment.Center).size(44.dp), color = Color.White, strokeWidth = 3.dp)
        val problem = when (state) {
            is PlaybackState.Error -> state.message
            null -> engine.exceptionOrNull()?.message?.lineSequence()?.firstOrNull() ?: "libmpv not available"
            else -> null
        }
        problem?.let { Text(it, color = Color.White, modifier = Modifier.align(Alignment.Center).padding(top = 90.dp)) }
        Box(Modifier.fillMaxSize().graphicsLayer { this.alpha = alpha }) {
            // Top: back and title over a soft shade.
            Row(Modifier.fillMaxWidth().background(Brush.verticalGradient(listOf(Color.Black.copy(alpha = .7f), Color.Transparent)))
                .padding(start = 20.dp, end = 20.dp, top = 18.dp, bottom = 40.dp), verticalAlignment = Alignment.CenterVertically) {
                RoundButton(Icons.AutoMirrored.Filled.ArrowBack, "Back", 42.dp) { onClose() }
                Spacer(Modifier.width(14.dp))
                Text(p.title, color = Color.White, fontSize = 18.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
            }
            // Bottom: seek bar, times and buttons.
            Column(Modifier.align(Alignment.BottomCenter).fillMaxWidth()
                .background(Brush.verticalGradient(listOf(Color.Transparent, Color.Black.copy(alpha = .8f))))
                .padding(start = 28.dp, end = 28.dp, top = 48.dp, bottom = 20.dp)) {
                val shownPos = scrub?.let { (it * duration).toLong() } ?: position
                Slider(value = if (duration > 0) shownPos.toFloat() / duration else 0f,
                    onValueChange = { scrub = it; poke() },
                    onValueChangeFinished = { scrub?.let { e?.seekTo((it * duration).toLong()) }; scrub = null },
                    enabled = duration > 0,
                    colors = SliderDefaults.colors(thumbColor = Color.White, activeTrackColor = Color.White,
                        inactiveTrackColor = Color.White.copy(alpha = .25f), disabledThumbColor = Color.White.copy(alpha = .4f)),
                    modifier = Modifier.fillMaxWidth().height(24.dp))
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    RoundButton(Icons.Filled.Replay10, "Back 10 seconds", 40.dp) { e?.seekBy(-10_000); poke() }
                    Spacer(Modifier.width(10.dp))
                    RoundButton(if (playingNow) Icons.Filled.Pause else Icons.Filled.PlayArrow, if (playingNow) "Pause" else "Play", 52.dp, solid = true) {
                        e?.setPlaying(!playingNow); poke()
                    }
                    Spacer(Modifier.width(10.dp))
                    RoundButton(Icons.Filled.Forward10, "Forward 10 seconds", 40.dp) { e?.seekBy(10_000); poke() }
                    Spacer(Modifier.width(18.dp))
                    Text("${clock(shownPos)} / ${clock(duration)}", color = Color.White.copy(alpha = .85f), fontSize = 14.sp)
                    Spacer(Modifier.weight(1f))
                    if (duration > 0) Text("Ends at " + java.time.LocalTime.now().plusSeconds((duration - shownPos) / 1000)
                        .format(java.time.format.DateTimeFormatter.ofPattern("h:mm a")), color = Color.White.copy(alpha = .6f), fontSize = 13.sp)
                    Spacer(Modifier.width(14.dp))
                    RoundButton(Icons.Filled.Fullscreen, "Fullscreen", 40.dp) { onFullscreen() }
                }
            }
        }
    }
}

@Composable
private fun RoundButton(icon: androidx.compose.ui.graphics.vector.ImageVector, label: String, size: androidx.compose.ui.unit.Dp,
    solid: Boolean = false, onClick: () -> Unit) {
    Box(Modifier.size(size).clip(CircleShape).background(if (solid) Color.White else Color.White.copy(alpha = .14f)).clickable(onClick = onClick),
        contentAlignment = Alignment.Center) {
        Icon(icon, label, tint = if (solid) Color.Black else Color.White, modifier = Modifier.size(size * .5f))
    }
}
