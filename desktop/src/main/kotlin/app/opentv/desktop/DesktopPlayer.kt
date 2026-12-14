/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.*
import androidx.compose.ui.input.pointer.*
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.opentv.data.model.PlaybackPosition
import app.opentv.desktop.mpv.MpvPlayerEngine
import app.opentv.desktop.mpv.MpvPlayerEngineFactory
import app.opentv.player.PlaybackRequest
import app.opentv.player.PlaybackState
import app.opentv.player.PlayerTrack
import app.opentv.player.PlayerTrackType
import app.opentv.player.VideoScale
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.util.prefs.Preferences

/**
 * Something to play: its URL, title, the key its position is saved under, what comes after it (a show's next
 * episodes), and where its opening titles and end credits are (your own files: the server finds them).
 */
data class Playing(val url: String, val title: String, val key: String?, val subtitle: String? = null, val next: List<Playing> = emptyList(),
    val intro: Skip? = null, val credits: Skip? = null)

/** A stretch to offer skipping, in seconds into the file. */
data class Skip(val start: Double, val end: Double) {
    operator fun contains(seconds: Double) = seconds >= start && seconds < end - 1.0
}

/** Render-only: start this many seconds in (the skip intro render). */
internal var ShotSeek: Double? = null

/** Player choices that carry over between films and sessions, like the phone's settings. */
private object PlayerPrefs {
    private val p = Preferences.userRoot().node("jasktv/player")
    var volume: Float get() = p.getFloat("volume", 1f); set(v) = p.putFloat("volume", v)
    var scale: VideoScale get() = runCatching { VideoScale.valueOf(p.get("scale", "FIT")) }.getOrDefault(VideoScale.FIT); set(v) = p.put("scale", v.name)
    /** Null until you pick: then mpv's own choice per file stands (subtitles for foreign-language audio). */
    var subtitles: Boolean? get() = p.get("subtitles", null)?.toBoolean(); set(v) = if (v == null) p.remove("subtitles") else p.putBoolean("subtitles", v)
    var autoplayNext: Boolean get() = p.getBoolean("autoplayNext", true); set(v) = p.putBoolean("autoplayNext", v)
}

/** Renders only: keep the controls up so a still shows them. */
internal var PinControls = false
internal var ShotPanel = ""

private enum class Panel { NONE, TRACKS, SPEED, DISPLAY, INFO }

private val Speeds = listOf(0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0)
private val OverVideo = Color.White.copy(alpha = .18f)
private val PanelFill = Color(0xE6181818)

private fun clock(ms: Long): String {
    val s = (ms / 1000).coerceAtLeast(0)
    return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
}

/** A blank pointer for while the controls are hidden (the default one where there is no screen). */
private val HiddenPointer: PointerIcon by lazy {
    runCatching {
        PointerIcon(java.awt.Toolkit.getDefaultToolkit().createCustomCursor(
            java.awt.image.BufferedImage(1, 1, java.awt.image.BufferedImage.TYPE_INT_ARGB), java.awt.Point(0, 0), "none"))
    }.getOrDefault(PointerIcon.Default)
}

/**
 * The desktop player, with what the phone's has (audio & subtitles, display size, stream info, "Ends at") plus what a
 * mouse and keyboard want: volume, speed, a hover-preview scrubber, up next.
 *
 * Mouse: click the picture to play or pause, double-click for fullscreen, scroll to change volume.
 * Keys: Space/K play·pause · ←/→ 10 s · J/L 30 s · ↑/↓ volume · M mute · C subtitles on/off · F fullscreen ·
 * N next episode · S skip intro / credits · I stream info · [ ] speed · 0–9 jump to 0–90 % · Esc closes a menu, leaves fullscreen, then goes back.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun Player(start: Playing, fullscreen: Boolean, onFullscreen: () -> Unit, onClose: () -> Unit) {
    var p by remember { mutableStateOf(start) }
    key(p) { PlayerFor(p, fullscreen, onFullscreen, onClose, onNext = { next -> p = next }) }
}

@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun PlayerFor(p: Playing, fullscreen: Boolean, onFullscreen: () -> Unit, onClose: () -> Unit, onNext: (Playing) -> Unit) {
    val scope = remember { CoroutineScope(SupervisorJob() + Dispatchers.IO) }
    val engine = remember { runCatching { MpvPlayerEngineFactory().create(scope) } }
    val e = engine.getOrNull()
    val mpv = e as? MpvPlayerEngine
    val positions = remember { DesktopGraph.database.positions() }
    val next = p.next.firstOrNull()?.let { it.copy(next = p.next.drop(1)) }
    fun save() {
        val e2 = e ?: return
        val key = p.key ?: return
        val pos = e2.positionMillis; val dur = e2.durationMillis
        if (dur <= 0 || pos < 5_000) return
        kotlinx.coroutines.runBlocking(Dispatchers.IO) { positions.upsert(PlaybackPosition(1L, key, pos, dur, System.currentTimeMillis())) }
    }
    var volume by remember { mutableStateOf(PlayerPrefs.volume) }
    var muted by remember { mutableStateOf(false) }
    var scale by remember { mutableStateOf(PlayerPrefs.scale) }
    var speed by remember { mutableStateOf(1.0) }
    DisposableEffect(e) {
        e?.play(PlaybackRequest(url = p.url, title = p.title, userAgent = "OpenTV/0.1 (Android)", isLive = false), debounce = false)
        e?.setVolume(volume)
        onDispose { runCatching { save() }; e?.release(); scope.cancel() }
    }
    LaunchedEffect(volume, muted) { e?.setVolume(if (muted) 0f else volume); PlayerPrefs.volume = volume }
    LaunchedEffect(speed) { mpv?.setSpeed(speed) }
    // Resume once the length is known; then save every 5 s.
    LaunchedEffect(e) {
        val e2 = e ?: return@LaunchedEffect
        val saved = p.key?.let { k -> withContext(Dispatchers.IO) { positions.get(1L, k) } }
        while (e2.durationMillis <= 0) delay(200)
        if (saved != null && !saved.isFinished && saved.positionMillis > 30_000) e2.seekTo(saved.positionMillis - 3_000)
        ShotSeek?.let { e2.seekTo((it * 1000).toLong()) }
        while (true) { delay(5_000); withContext(Dispatchers.IO) { runCatching { save() } } }
    }
    val state = e?.state?.collectAsState()?.value
    val status = e?.status?.collectAsState()?.value
    val tracks = e?.tracks?.collectAsState()?.value.orEmpty()
    // Subtitles as you last chose them; until you choose, mpv's pick for the file.
    LaunchedEffect(tracks.isNotEmpty()) { if (tracks.isNotEmpty()) PlayerPrefs.subtitles?.let { e?.setSubtitlesEnabled(it) } }
    var position by remember { mutableStateOf(0L) }
    var duration by remember { mutableStateOf(0L) }
    var buffered by remember { mutableStateOf(0L) }
    LaunchedEffect(e) { while (true) { e?.let { position = it.positionMillis; duration = it.durationMillis; buffered = it.bufferedPositionMillis }; delay(250) } }
    var lastMove by remember { mutableStateOf(System.currentTimeMillis()) }
    var now by remember { mutableStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) { while (true) { delay(250); now = System.currentTimeMillis() } }
    var panel by remember { mutableStateOf(runCatching { Panel.valueOf(ShotPanel) }.getOrDefault(Panel.NONE)) }
    var scrubbing by remember { mutableStateOf(false) }
    var overControls by remember { mutableStateOf(false) }
    val playingNow = status?.isPlaying == true
    val shown = PinControls || !playingNow || scrubbing || overControls || panel != Panel.NONE || now - lastMove < 3_000
    val alpha by animateFloatAsState(if (shown) 1f else 0f, tween(220))
    // A brief mark in the middle for what a key or click just did (pause, +10 s, volume…), as on the phone.
    var flash by remember { mutableStateOf<Pair<ImageVector, String>?>(null) }
    var flashAt by remember { mutableStateOf(0L) }
    fun flash(icon: ImageVector, text: String = "") { flash = icon to text; flashAt = System.currentTimeMillis() }
    fun poke() { lastMove = System.currentTimeMillis() }
    fun togglePlay() { e?.setPlaying(!playingNow); flash(if (playingNow) Icons.Filled.Pause else Icons.Filled.PlayArrow) }
    fun seekBy(ms: Long) { e?.seekBy(ms); flash(if (ms < 0) Icons.Filled.FastRewind else Icons.Filled.FastForward, "${if (ms < 0) "−" else "+"}${kotlin.math.abs(ms) / 1000} s") }
    fun nudgeVolume(by: Float) { muted = false; volume = (volume + by).coerceIn(0f, 1f); flash(Icons.AutoMirrored.Filled.VolumeUp, "${(volume * 100).toInt()}%") }
    fun toggleSubtitles() {
        val on = tracks.none { it.type == PlayerTrackType.TEXT && it.isSelected }
        e?.setSubtitlesEnabled(on); PlayerPrefs.subtitles = on
        flash(Icons.Filled.ClosedCaption, if (on) "Subtitles on" else "Subtitles off")
    }
    fun playNext() { val n = next ?: return; runCatching { save() }; onNext(n) }

    // Skip intro / skip credits: while in the stretch the server found. Credits that run to the end of the file
    // bring up Up next instead (when there's a next episode); credits with a scene after them skip to that scene.
    val seconds = position / 1000.0
    val creditsToEnd = p.credits != null && duration > 0 && p.credits.end >= duration / 1000.0 - 2.0
    val skip: Pair<String, Skip>? = when {
        p.intro != null && seconds in p.intro -> "Skip intro" to p.intro
        p.credits != null && seconds in p.credits && !(creditsToEnd && next != null) -> "Skip credits" to p.credits
        else -> null
    }
    fun skipNow() {
        val (label, s) = skip ?: return
        if (label == "Skip credits" && creditsToEnd) { e?.seekTo(duration - 500); return }
        e?.seekTo((s.end * 1000).toLong()); flash(Icons.Filled.FastForward, label.removePrefix("Skip ").replaceFirstChar { it.uppercase() } + " skipped")
    }

    // Up next: from the start of the end credits (else the last 30 s) of an episode, a card counts down 10 s and
    // plays the next one.
    val remaining = if (duration > 0) duration - position else Long.MAX_VALUE
    val ended = state is PlaybackState.Idle && duration > 0 && position >= duration - 2_000
    val inEndCredits = creditsToEnd && seconds >= p.credits!!.start
    val upNext = next != null && duration > 60_000 && (remaining < 30_000 || ended || inEndCredits)
    var upNextCancelled by remember { mutableStateOf(false) }
    var countdown by remember { mutableStateOf(10) }
    LaunchedEffect(upNext, upNextCancelled) {
        if (!upNext || upNextCancelled || !PlayerPrefs.autoplayNext) return@LaunchedEffect
        countdown = 10
        while (countdown > 0) { delay(1_000); countdown-- }
        playNext()
    }

    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    Box(Modifier.fillMaxSize().background(Color.Black)
        .pointerHoverIcon(if (shown) PointerIcon.Default else HiddenPointer)
        .onPointerEvent(PointerEventType.Move) { poke() }
        .onPointerEvent(PointerEventType.Scroll) { ev ->
            val dy = ev.changes.firstOrNull()?.scrollDelta?.y ?: 0f
            if (dy != 0f) { nudgeVolume(if (dy < 0) .05f else -.05f); poke() }
        }
        .focusRequester(focus).focusable()
        .onPreviewKeyEvent { k ->
            if (k.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
            poke()
            val digit = listOf(Key.Zero, Key.One, Key.Two, Key.Three, Key.Four, Key.Five, Key.Six, Key.Seven, Key.Eight, Key.Nine).indexOf(k.key)
            when {
                k.key == Key.Spacebar || k.key == Key.K -> togglePlay()
                k.key == Key.DirectionLeft -> seekBy(if (k.isShiftPressed) -30_000 else -10_000)
                k.key == Key.DirectionRight -> seekBy(if (k.isShiftPressed) 30_000 else 10_000)
                k.key == Key.J -> seekBy(-30_000)
                k.key == Key.L -> seekBy(30_000)
                k.key == Key.DirectionUp -> nudgeVolume(.05f)
                k.key == Key.DirectionDown -> nudgeVolume(-.05f)
                k.key == Key.M -> { muted = !muted; flash(if (muted) Icons.AutoMirrored.Filled.VolumeOff else Icons.AutoMirrored.Filled.VolumeUp, if (muted) "Muted" else "${(volume * 100).toInt()}%") }
                k.key == Key.C -> toggleSubtitles()
                k.key == Key.F -> onFullscreen()
                k.key == Key.N -> playNext()
                k.key == Key.S && skip != null -> skipNow()
                k.key == Key.I -> panel = if (panel == Panel.INFO) Panel.NONE else Panel.INFO
                k.key == Key.LeftBracket -> { speed = Speeds.lastOrNull { it < speed } ?: speed; flash(Icons.Filled.Speed, "${speed}×") }
                k.key == Key.RightBracket -> { speed = Speeds.firstOrNull { it > speed } ?: speed; flash(Icons.Filled.Speed, "${speed}×") }
                digit >= 0 && duration > 0 -> e?.seekTo(duration * digit / 10)
                k.key == Key.Escape -> when {
                    panel != Panel.NONE -> panel = Panel.NONE
                    fullscreen -> onFullscreen()
                    else -> onClose()
                }
                else -> return@onPreviewKeyEvent false
            }
            true
        }) {
        e?.surface?.Content(Modifier.fillMaxSize(), scale, transparent = false)
        Box(Modifier.fillMaxSize().pointerInput(e) {
            detectTapGestures(onTap = { poke(); if (panel != Panel.NONE) panel = Panel.NONE else togglePlay() }, onDoubleTap = { onFullscreen() })
        })
        val busy = state is PlaybackState.Buffering || (e != null && duration <= 0 && state !is PlaybackState.Error)
        if (busy) CircularProgressIndicator(Modifier.align(Alignment.Center).size(48.dp), color = Color.White, strokeWidth = 3.dp)
        val problem = when (state) {
            is PlaybackState.Error -> state.message
            null -> engine.exceptionOrNull()?.message?.lineSequence()?.firstOrNull() ?: "libmpv not available"
            else -> null
        }
        problem?.let {
            Column(Modifier.align(Alignment.Center), horizontalAlignment = Alignment.CenterHorizontally) {
                Text("Can't play this", color = Color.White, fontSize = 22.sp, fontWeight = FontWeight.SemiBold)
                Spacer(Modifier.height(8.dp))
                Text(it, color = Color.White.copy(alpha = .75f), fontSize = 14.sp)
                Spacer(Modifier.height(18.dp))
                Pill(Icons.Filled.Refresh, "Try again", solid = true) { e?.retry() }
            }
        }
        // The centre flash.
        val flashShown = flash != null && now - flashAt < 700
        AnimatedVisibility(flashShown, Modifier.align(Alignment.Center), enter = fadeIn(tween(80)), exit = fadeOut(tween(300))) {
            val (icon, text) = flash ?: (Icons.Filled.PlayArrow to "")
            Column(Modifier.clip(RoundedCornerShape(20.dp)).background(Color.Black.copy(alpha = .45f)).padding(horizontal = 22.dp, vertical = 16.dp),
                horizontalAlignment = Alignment.CenterHorizontally) {
                Icon(icon, null, tint = Color.White, modifier = Modifier.size(40.dp))
                if (text.isNotEmpty()) Text(text, color = Color.White, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
            }
        }

        Box(Modifier.fillMaxSize().graphicsLayer { this.alpha = alpha }) {
            if (alpha > 0f) {
                // Scrims as on the phone: dark at the top for the title, darker at the bottom for the controls.
                Box(Modifier.fillMaxWidth().height(180.dp).background(Brush.verticalGradient(listOf(Color.Black.copy(alpha = .72f), Color.Transparent))))
                Box(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(260.dp)
                    .background(Brush.verticalGradient(listOf(Color.Transparent, Color.Black.copy(alpha = .85f)))))
                // Header: back and title left; clock, Ends at and the quality badge right.
                Row(Modifier.fillMaxWidth().padding(start = 28.dp, end = 28.dp, top = 22.dp).hoverTracked { overControls = it },
                    verticalAlignment = Alignment.CenterVertically) {
                    RoundButton(Icons.AutoMirrored.Filled.ArrowBack, "Back (Esc)", 44.dp) { onClose() }
                    Spacer(Modifier.width(16.dp))
                    Column(Modifier.weight(1f)) {
                        p.subtitle?.let { Text(it, color = Color.White.copy(alpha = .7f), fontSize = 13.sp, fontWeight = FontWeight.Medium) }
                        Text(p.title, color = Color.White, fontSize = 20.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    Column(horizontalAlignment = Alignment.End) {
                        Text(java.time.LocalTime.now().format(java.time.format.DateTimeFormatter.ofPattern("h:mm a")),
                            color = Color.White, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
                        if (duration > 0) Text("Ends at " + java.time.LocalTime.now().plusSeconds(((duration - position) / speed / 1000).toLong())
                            .format(java.time.format.DateTimeFormatter.ofPattern("h:mm a")), color = Color.White.copy(alpha = .7f), fontSize = 13.sp)
                    }
                    Spacer(Modifier.width(14.dp))
                    QualityBadge(mpv, panel == Panel.INFO) { panel = if (panel == Panel.INFO) Panel.NONE else Panel.INFO }
                }
                // Bottom: the scrubber over one row of controls.
                Column(Modifier.align(Alignment.BottomCenter).fillMaxWidth().padding(start = 28.dp, end = 28.dp, bottom = 22.dp)
                    .hoverTracked { overControls = it }) {
                    Scrubber(position, duration, buffered, onScrub = { scrubbing = it; poke() }) { e?.seekTo(it) }
                    Spacer(Modifier.height(10.dp))
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        PlayPausePill(playingNow) { togglePlay(); poke() }
                        RoundButton(Icons.Filled.Replay10, "Back 10 s (←)", 44.dp) { seekBy(-10_000); poke() }
                        RoundButton(Icons.Filled.Forward10, "Forward 10 s (→)", 44.dp) { seekBy(10_000); poke() }
                        if (next != null) RoundButton(Icons.Filled.SkipNext, "Next: ${next.title} (N)", 44.dp) { playNext() }
                        VolumeControl(volume, muted, onMute = { muted = !muted }) { muted = false; volume = it; poke() }
                        Text("${clock(position)} / ${clock(duration)}", color = Color.White.copy(alpha = .85f), fontSize = 14.sp,
                            modifier = Modifier.padding(start = 6.dp))
                        Spacer(Modifier.weight(1f))
                        Pill(Icons.Filled.ClosedCaption, "Audio & subtitles", active = panel == Panel.TRACKS) {
                            panel = if (panel == Panel.TRACKS) Panel.NONE else Panel.TRACKS
                        }
                        Pill(Icons.Filled.Speed, if (speed == 1.0) "Speed" else "${speed}×", active = panel == Panel.SPEED) {
                            panel = if (panel == Panel.SPEED) Panel.NONE else Panel.SPEED
                        }
                        RoundButton(Icons.Filled.AspectRatio, "Display size", 44.dp, active = panel == Panel.DISPLAY) {
                            panel = if (panel == Panel.DISPLAY) Panel.NONE else Panel.DISPLAY
                        }
                        RoundButton(if (fullscreen) Icons.Filled.FullscreenExit else Icons.Filled.Fullscreen,
                            if (fullscreen) "Exit fullscreen (F)" else "Fullscreen (F)", 44.dp) { onFullscreen() }
                    }
                }
                val panelPlace = Modifier.align(Alignment.BottomEnd).padding(end = 28.dp, bottom = 120.dp).hoverTracked { overControls = it }
                when (panel) {
                    Panel.TRACKS -> TracksPanel(tracks, panelPlace, onAudio = { e?.selectTrack(it) },
                        onText = { t -> if (t == null) { e?.disableText(); PlayerPrefs.subtitles = false } else { e?.selectTrack(t); PlayerPrefs.subtitles = true } })
                    Panel.SPEED -> OptionPanel("Speed", Speeds.map { s -> (if (s == 1.0) "Normal" else "${s}×") to (s == speed) }, panelPlace) { speed = Speeds[it] }
                    Panel.DISPLAY -> OptionPanel("Display size", listOf("Fit" to (scale == VideoScale.FIT), "Fill" to (scale == VideoScale.CROP),
                        "Stretch" to (scale == VideoScale.STRETCH)), panelPlace) {
                        scale = listOf(VideoScale.FIT, VideoScale.CROP, VideoScale.STRETCH)[it]; PlayerPrefs.scale = scale
                    }
                    Panel.INFO -> InfoCard(mpv, Modifier.align(Alignment.TopEnd).padding(end = 28.dp, top = 84.dp))
                    Panel.NONE -> Unit
                }
            }
        }
        // Skip intro / credits: bottom right, above the controls whether or not they're showing (as Up next).
        androidx.compose.animation.AnimatedVisibility(skip != null && !upNext,
            Modifier.align(Alignment.BottomEnd).padding(end = 28.dp, bottom = if (shown) 120.dp else 40.dp),
            enter = androidx.compose.animation.fadeIn(tween(200)), exit = androidx.compose.animation.fadeOut(tween(200))) {
            var label by remember { mutableStateOf("") }
            skip?.let { label = it.first }
            TooltipArea("$label (S)") { SkipPill(label) { skipNow() } }
        }
        // Up next sits above the controls whether or not they're showing.
        if (upNext && next != null) UpNextCard(next, if (upNextCancelled || !PlayerPrefs.autoplayNext) null else countdown,
            Modifier.align(Alignment.BottomEnd).padding(end = 28.dp, bottom = if (shown) 120.dp else 40.dp),
            onPlay = { playNext() }, onCancel = { upNextCancelled = true })
    }
}

/** Reports whether the mouse is over this part of the controls, so they don't hide under it. */
@OptIn(ExperimentalComposeUiApi::class)
private fun Modifier.hoverTracked(onHover: (Boolean) -> Unit) =
    onPointerEvent(PointerEventType.Enter) { onHover(true) }.onPointerEvent(PointerEventType.Exit) { onHover(false) }

@Composable
private fun RoundButton(icon: ImageVector, label: String, size: Dp, active: Boolean = false, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    TooltipArea(label) {
        Box(Modifier.size(size).clip(CircleShape).background(when { active -> Color.White.copy(alpha = .34f); hovered -> Color.White.copy(alpha = .28f); else -> OverVideo })
            .hoverable(interaction).pointerHoverIcon(PointerIcon.Hand).clickable(onClick = onClick), contentAlignment = Alignment.Center) {
            Icon(icon, label, tint = Color.White, modifier = Modifier.size(size * .5f))
        }
    }
}

@Composable
private fun Pill(icon: ImageVector, label: String, active: Boolean = false, solid: Boolean = false, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    Row(Modifier.height(44.dp).clip(RoundedCornerShape(50))
        .background(when { solid -> Color.White; active -> Color.White.copy(alpha = .34f); hovered -> Color.White.copy(alpha = .28f); else -> OverVideo })
        .hoverable(interaction).pointerHoverIcon(PointerIcon.Hand).clickable(onClick = onClick).padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Icon(icon, null, tint = if (solid) Color.Black else Color.White, modifier = Modifier.size(20.dp))
        Spacer(Modifier.width(8.dp))
        Text(label, color = if (solid) Color.Black else Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
    }
}

/** The white Play/Pause pill that leads the row, as on the phone and TV. */
@Composable
private fun PlayPausePill(playing: Boolean, onClick: () -> Unit) {
    TooltipArea("Space") {
        Row(Modifier.height(48.dp).clip(RoundedCornerShape(50)).background(Color.White).pointerHoverIcon(PointerIcon.Hand)
            .clickable(onClick = onClick).padding(start = 14.dp, end = 20.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(if (playing) Icons.Filled.Pause else Icons.Filled.PlayArrow, null, tint = Color.Black, modifier = Modifier.size(26.dp))
            Spacer(Modifier.width(6.dp))
            Text(if (playing) "Pause" else "Play", color = Color.Black, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
        }
    }
}

/** Mute button; the slider opens beside it on hover. */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun VolumeControl(volume: Float, muted: Boolean, onMute: () -> Unit, onVolume: (Float) -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    var dragging by remember { mutableStateOf(false) }
    val open = hovered || dragging
    val width by animateFloatAsState(if (open) 110f else 0f, tween(160))
    Row(Modifier.height(44.dp).clip(RoundedCornerShape(50)).background(if (open) OverVideo else Color.Transparent).hoverable(interaction),
        verticalAlignment = Alignment.CenterVertically) {
        RoundButton(if (muted || volume == 0f) Icons.AutoMirrored.Filled.VolumeOff else Icons.AutoMirrored.Filled.VolumeUp,
            if (muted) "Unmute (M)" else "Mute (M)", 44.dp, onClick = onMute)
        if (width > 1f) {
            var widthPx by remember { mutableStateOf(1) }
            fun at(x: Float) = (x / widthPx).coerceIn(0f, 1f)
            Box(Modifier.width(width.dp).padding(end = 14.dp).height(44.dp).onSizeChanged { widthPx = it.width.coerceAtLeast(1) }
                .pointerHoverIcon(PointerIcon.Hand)
                .pointerInput(Unit) {
                    detectTapGestures { onVolume(at(it.x)) }
                }
                .pointerInput(Unit) {
                    detectDragGestures(onDragStart = { dragging = true; onVolume(at(it.x)) }, onDragEnd = { dragging = false },
                        onDragCancel = { dragging = false }) { change, _ -> onVolume(at(change.position.x)) }
                }, contentAlignment = Alignment.CenterStart) {
                Box(Modifier.fillMaxWidth().height(4.dp).clip(RoundedCornerShape(2.dp)).background(Color.White.copy(alpha = .3f)))
                Box(Modifier.fillMaxWidth(if (muted) 0f else volume).height(4.dp).clip(RoundedCornerShape(2.dp)).background(Color.White))
            }
        }
    }
}

/** The seek bar: buffered ahead in grey, a time bubble over the mouse, click or drag to seek. */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun Scrubber(position: Long, duration: Long, buffered: Long, onScrub: (Boolean) -> Unit, onSeek: (Long) -> Unit) {
    var widthPx by remember { mutableStateOf(1) }
    var hoverX by remember { mutableStateOf<Float?>(null) }
    var dragX by remember { mutableStateOf<Float?>(null) }
    val density = LocalDensity.current
    fun fraction(x: Float) = (x / widthPx).coerceIn(0f, 1f)
    val active = hoverX != null || dragX != null
    val thick by animateFloatAsState(if (active) 7f else 4f, tween(120))
    val shownFraction = dragX?.let(::fraction) ?: if (duration > 0) position.toFloat() / duration else 0f
    Box(Modifier.fillMaxWidth().height(30.dp).onSizeChanged { widthPx = it.width.coerceAtLeast(1) }
        .pointerHoverIcon(if (duration > 0) PointerIcon.Hand else PointerIcon.Default)
        .onPointerEvent(PointerEventType.Move) { hoverX = it.changes.first().position.x }
        .onPointerEvent(PointerEventType.Exit) { hoverX = null }
        .pointerInput(duration) {
            if (duration <= 0) return@pointerInput
            detectTapGestures { onSeek((fraction(it.x) * duration).toLong()) }
        }
        .pointerInput(duration) {
            if (duration <= 0) return@pointerInput
            detectDragGestures(onDragStart = { dragX = it.x; onScrub(true) },
                onDragEnd = { dragX?.let { onSeek((fraction(it) * duration).toLong()) }; dragX = null; onScrub(false) },
                onDragCancel = { dragX = null; onScrub(false) }) { change, _ -> dragX = change.position.x; hoverX = change.position.x }
        }, contentAlignment = Alignment.CenterStart) {
        val shape = RoundedCornerShape(50)
        Box(Modifier.fillMaxWidth().height(thick.dp).clip(shape).background(Color.White.copy(alpha = .22f)))
        if (duration > 0) Box(Modifier.fillMaxWidth((buffered.toFloat() / duration).coerceIn(0f, 1f)).height(thick.dp).clip(shape).background(Color.White.copy(alpha = .35f)))
        Box(Modifier.fillMaxWidth(shownFraction.coerceIn(0f, 1f)).height(thick.dp).clip(shape).background(Color.White))
        if (active || duration > 0) {
            val knob = if (active) 16.dp else 0.dp
            Box(Modifier.offset { IntOffset((shownFraction * widthPx - with(density) { knob.toPx() } / 2).toInt(), 0) }.size(knob).clip(CircleShape).background(Color.White))
        }
        val x = dragX ?: hoverX
        if (x != null && duration > 0) {
            val label = clock((fraction(x) * duration).toLong())
            Text(label, color = Color.Black, fontSize = 13.sp, fontWeight = FontWeight.SemiBold,
                modifier = Modifier.offset { IntOffset((x - with(density) { 26.dp.toPx() }).toInt().coerceIn(0, widthPx - with(density) { 56.dp.toPx() }.toInt()),
                    -with(density) { 30.dp.toPx() }.toInt()) }
                    .clip(RoundedCornerShape(8.dp)).background(Color.White).padding(horizontal = 8.dp, vertical = 3.dp))
        }
    }
}

@Composable
private fun PanelCard(title: String, modifier: Modifier, content: @Composable ColumnScope.() -> Unit) {
    Column(modifier.widthIn(min = 240.dp, max = 340.dp).clip(RoundedCornerShape(18.dp)).background(PanelFill)
        .border(1.dp, Color.White.copy(alpha = .12f), RoundedCornerShape(18.dp)).padding(vertical = 10.dp)) {
        Text(title, color = Color.White.copy(alpha = .6f), fontSize = 12.sp, fontWeight = FontWeight.SemiBold,
            modifier = Modifier.padding(horizontal = 18.dp, vertical = 6.dp))
        content()
    }
}

@Composable
private fun OptionRow(label: String, selected: Boolean, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    Row(Modifier.fillMaxWidth().background(if (hovered) Color.White.copy(alpha = .08f) else Color.Transparent).hoverable(interaction)
        .pointerHoverIcon(PointerIcon.Hand).clickable(onClick = onClick).padding(horizontal = 18.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.width(26.dp)) { if (selected) Icon(Icons.Filled.Check, null, tint = Color.White, modifier = Modifier.size(18.dp)) }
        Text(label, color = Color.White, fontSize = 14.sp, fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun OptionPanel(title: String, options: List<Pair<String, Boolean>>, modifier: Modifier, onPick: (Int) -> Unit) {
    PanelCard(title, modifier) { options.forEachIndexed { i, (label, sel) -> OptionRow(label, sel) { onPick(i) } } }
}

private fun trackName(t: PlayerTrack): String {
    val lang = t.language?.let { code -> runCatching { java.util.Locale.forLanguageTag(code).getDisplayLanguage(java.util.Locale.ENGLISH) }.getOrNull()
        ?.takeIf { it.isNotBlank() && it != code } ?: code.uppercase() }
    val label = t.label?.takeIf { it.isNotBlank() && !it.equals(t.language, true) && !it.equals(lang, true) }
    return listOfNotNull(lang, label).joinToString(" · ").ifBlank { "Track ${t.index}" }
}

/** Audio and subtitles side by side, like the phone's JaskTracksMenu. */
@Composable
private fun TracksPanel(tracks: List<PlayerTrack>, modifier: Modifier, onAudio: (PlayerTrack) -> Unit, onText: (PlayerTrack?) -> Unit) {
    val audio = tracks.filter { it.type == PlayerTrackType.AUDIO && it.isSupported }
    val text = tracks.filter { it.type == PlayerTrackType.TEXT && it.isSupported }
    Row(modifier.clip(RoundedCornerShape(18.dp)).background(PanelFill).border(1.dp, Color.White.copy(alpha = .12f), RoundedCornerShape(18.dp))) {
        Column(Modifier.width(260.dp).padding(vertical = 10.dp)) {
            Text("Audio", color = Color.White.copy(alpha = .6f), fontSize = 12.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(horizontal = 18.dp, vertical = 6.dp))
            if (audio.isEmpty()) Text("Only one", color = Color.White.copy(alpha = .5f), fontSize = 14.sp, modifier = Modifier.padding(horizontal = 18.dp, vertical = 10.dp))
            LazyColumn(Modifier.heightIn(max = 320.dp)) { items(audio) { t -> OptionRow(trackName(t), t.isSelected) { onAudio(t) } } }
        }
        Box(Modifier.width(1.dp).height(120.dp).align(Alignment.CenterVertically).background(Color.White.copy(alpha = .1f)))
        Column(Modifier.width(260.dp).padding(vertical = 10.dp)) {
            Text("Subtitles", color = Color.White.copy(alpha = .6f), fontSize = 12.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(horizontal = 18.dp, vertical = 6.dp))
            LazyColumn(Modifier.heightIn(max = 320.dp)) {
                item { OptionRow("Off", text.none { it.isSelected }) { onText(null) } }
                items(text) { t -> OptionRow(trackName(t), t.isSelected) { onText(t) } }
            }
        }
    }
}

private fun qualityOf(width: Int, height: Int): String? = when {
    width >= 3200 || height >= 1800 -> "4K"
    width >= 1800 || height >= 1000 -> "1080p"
    width >= 1200 || height >= 700 -> "720p"
    height > 0 -> "${height}p"
    else -> null
}

/** The resolution badge in the header; opens stream info, like the phone's quality badge. */
@Composable
private fun QualityBadge(mpv: MpvPlayerEngine?, open: Boolean, onClick: () -> Unit) {
    var label by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(mpv) { while (true) { label = mpv?.stats()?.let { qualityOf(it.width, it.height) }; delay(1_500) } }
    val text = label ?: return
    TooltipArea("Stream info (I)") {
        Text(text, color = if (open) Color.Black else Color.White, fontSize = 13.sp, fontWeight = FontWeight.Bold,
            modifier = Modifier.clip(RoundedCornerShape(8.dp)).background(if (open) Color.White else OverVideo).pointerHoverIcon(PointerIcon.Hand)
                .clickable(onClick = onClick).padding(horizontal = 10.dp, vertical = 6.dp))
    }
}

@Composable
private fun InfoCard(mpv: MpvPlayerEngine?, modifier: Modifier) {
    var stats by remember { mutableStateOf(mpv?.stats()) }
    LaunchedEffect(mpv) { while (true) { stats = mpv?.stats(); delay(1_000) } }
    val s = stats ?: return
    PanelCard("Stream info", modifier) {
        fun row(k: String, v: String?) = v?.takeIf { it.isNotBlank() }?.let { k to it }
        listOfNotNull(
            row("Picture", if (s.width > 0) "${s.width}×${s.height}" + (qualityOf(s.width, s.height)?.let { " · $it" } ?: "") else null),
            row("Frame rate", s.frameRate.takeIf { it > 0 }?.let { "%.3f fps".format(it).replace(".000", "") }),
            row("Video", s.videoCodec?.uppercase()),
            row("Video bitrate", s.declaredBitrate.takeIf { it > 0 }?.let { "%.1f Mb/s".format(it / 1_000_000f) }),
            row("Audio", listOfNotNull(s.audioCodec?.uppercase(), s.audioChannels.takeIf { it > 0 }?.let { when (it) { 6 -> "5.1"; 8 -> "7.1"; 2 -> "Stereo"; 1 -> "Mono"; else -> "$it ch" } })
                .joinToString(" · ")),
            row("Container", s.format),
            row("Buffered ahead", (s.bufferAheadMillis / 1000).takeIf { it > 0 }?.let { "$it s" }),
            row("Dropped frames", s.droppedFrames.takeIf { it > 0 }?.toString()),
        ).forEach { (k, v) ->
            Row(Modifier.padding(horizontal = 18.dp, vertical = 5.dp)) {
                Text(k, color = Color.White.copy(alpha = .6f), fontSize = 13.sp, modifier = Modifier.width(120.dp))
                Text(v, color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
            }
        }
    }
}

/** The skip intro / skip credits button: a white pill, the one solid thing over the video. */
@Composable
private fun SkipPill(label: String, onClick: () -> Unit) {
    val source = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    val hovered by source.collectIsHoveredAsState()
    Row(Modifier.height(48.dp).clip(RoundedCornerShape(50)).background(Color.White.copy(alpha = if (hovered) 1f else .92f))
        .hoverable(source).clickable(interactionSource = source, indication = null, onClick = onClick)
        .padding(start = 20.dp, end = 24.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Filled.SkipNext, null, tint = Color.Black, modifier = Modifier.size(22.dp))
        Spacer(Modifier.width(8.dp))
        Text(label, color = Color.Black, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
    }
}

@Composable
private fun UpNextCard(next: Playing, countdown: Int?, modifier: Modifier, onPlay: () -> Unit, onCancel: () -> Unit) {
    Column(modifier.width(320.dp).clip(RoundedCornerShape(18.dp)).background(PanelFill).border(1.dp, Color.White.copy(alpha = .12f), RoundedCornerShape(18.dp))
        .padding(18.dp)) {
        Text(if (countdown != null) "Up next in $countdown" else "Up next", color = Color.White.copy(alpha = .65f), fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
        Spacer(Modifier.height(4.dp))
        Text(next.title, color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis)
        Spacer(Modifier.height(12.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Pill(Icons.Filled.PlayArrow, "Play now", solid = true, onClick = onPlay)
            if (countdown != null) Pill(Icons.Filled.Close, "Cancel", onClick = onCancel)
        }
    }
}
