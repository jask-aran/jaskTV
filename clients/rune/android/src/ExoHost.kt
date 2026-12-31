package app.jasktv.rune

import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Color
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.Gravity
import android.view.PixelCopy
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.Tracks
import androidx.media3.common.VideoSize
import androidx.media3.common.text.Cue
import androidx.media3.common.text.CueGroup
import androidx.media3.common.util.MediaFormatUtil
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.datasource.HttpDataSource
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlaybackException
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.source.MediaPeriod
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.WrappingMediaSource
import androidx.media3.exoplayer.trackselection.DefaultTrackSelector
import androidx.media3.exoplayer.upstream.Allocator
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import androidx.media3.extractor.DefaultExtractorsFactory
import androidx.media3.extractor.Extractor
import androidx.media3.extractor.ExtractorOutput
import androidx.media3.extractor.ExtractorsFactory
import androidx.media3.extractor.TrackOutput
import androidx.media3.extractor.text.SubtitleParser
import androidx.media3.ui.AspectRatioFrameLayout
import androidx.media3.ui.SubtitleView
import okhttp3.OkHttpClient
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.util.Locale
import kotlin.math.abs
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

/** Language-free prefixes Rust reads to classify translated player errors (lib.rs NET_ERROR/TIMEOUT_ERROR/DEVICE_ERROR). */
internal const val NET_ERROR = "NET: "
internal const val TIMEOUT_ERROR = "TIMEOUT: "
internal const val DEVICE_ERROR = "DEVICE: "

/**
 * The ExoPlayer fast-path host: a [SurfaceView] (MediaCodec writes straight to the hardware
 * plane) under RuneView. RuneView is translucent app-wide on Android
 * (`App::transparent(true)`, lib.rs) and z-ordered on top (JaskActivity), and this host is
 * shown only while an exo item is open ([showOverlay]/[hideOverlay] still notify
 * [onOverlay], currently a no-op in JaskActivity). Rune then presents only the controls over
 * the video; no picture crosses into Rune's GPU and no frame redraws Rune.
 *
 * Built from code-only views ([AspectRatioFrameLayout] + [SurfaceView] + [SubtitleView], the
 * same pieces PlayerView assembles) instead of PlayerView itself: this app is packaged with
 * aapt2 by hand (tools/rune-android*.ps1/.sh), and PlayerView inflates media3-ui layouts that
 * would need AAR resource merging. Subtitle cues reach the [SubtitleView] through
 * [Player.Listener.onCues] (Media3 1.5 has no `setTextOutput`; PlayerView does the same).
 *
 * Threading: the player and every mutating method are main-thread only (the JaskActivity
 * statics post here). [snapshotText]/[tracksText] are @Volatile strings republished by the
 * player listener and a 5 Hz publisher, so Rust reads them from any thread. All mutating
 * calls are generation-fenced ([currentGen]): a close from an opener a newer open replaced
 * is ignored, which is what makes Rust's reopen-before-drop recovery safe.
 *
 * Playback policy mirrors the first app's PlayerController (tag compose-final) (app/src/main/java/app/opentv/
 * player/PlayerController.kt): OkHttp data source with a per-load User-Agent (plus any custom
 * headers Rust passes), IPTV load-error backoff (403/429/5xx retry 500 ms-8 s, max 5; 401/404
 * never), deep buffers (15 s/60 s, 2.5 s/5 s), live target offset 10 s, and up to 3 silent
 * restarts on player error before the error is published to Rust (whose poll then runs its
 * own recovery; there is no fallback engine). A live stream that hasn't begun has others behind
 * it, so its errors are published almost at once ([starting]). Buffers/player are kept across items (stop,
 * never release, between tunes) so channel changes reuse the codec.
 */
@OptIn(UnstableApi::class)
class ExoHost internal constructor(
    context: Context,
    private val onOverlay: (Boolean) -> Unit,
    private val fence: PaneFence = PaneFence(),
) : FrameLayout(context) {

    private val handler = Handler(Looper.getMainLooper())

    private val videoLayout = AspectRatioFrameLayout(context).apply {
        setResizeMode(AspectRatioFrameLayout.RESIZE_MODE_FIT)
    }
    private val surfaceView = SurfaceView(context).apply {
        isFocusable = false
        isFocusableInTouchMode = false
    }
    // Only subtitles that are pictures come here; Rune draws text (Subtitles.kt).
    private val subtitleView = SubtitleView(context).apply { isFocusable = false }
    private val subtitles = SubtitleSettings()
    private var pictureCues: List<Cue> = emptyList()

    init {
        visibility = View.GONE
        // Keep this host, videoLayout and the SurfaceView fully transparent: any background
        // fill on them composites in the window layer OVER the SurfaceView's BufferQueue
        // layer and blacks out the video. Black letterbox comes from JaskActivity's frame/
        // window background behind everything, showing through wherever this subtree paints
        // nothing. Subtitles stay transparent so cues render over the video surface only.
        subtitleView.setBackgroundColor(Color.TRANSPARENT)
        videoLayout.addView(
            surfaceView,
            ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT),
        )
        // Gravity.CENTER: AspectRatioFrameLayout measures itself to the fitted aspect (e.g.
        // 1920x799 in a 1080p window), and a match-parent child defaults to top-start gravity —
        // without this the picture sits at the top with all letterbox at the bottom. In ZOOM
        // (fill) mode it measures oversized instead, and centering crops symmetrically.
        addView(videoLayout, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT, Gravity.CENTER))
        addView(subtitleView, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        // Keep the subtitle bounds on the visible picture rect (see updateSubtitleBounds),
        // refreshed whenever this host's layout changes (rotation, PiP, aspect/fill changes).
        // Deferred via post{}: layout listeners fire mid-layout-pass, where a margin change
        // (plus requestLayout) is swallowed and the already-measured subtitle height then
        // lands offset past the window bottom (v21: 0,140-1920,1220 vs picture ..939).
        // Posting runs after the pass, so the margins get a fresh measure at the right height.
        // Idempotent: unchanged margins are a no-op, so the relayout cannot loop.
        addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> post { updateSubtitleBounds() } }
        videoLayout.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> post { updateSubtitleBounds() } }
        // First-frame/overlay correlation for device logs (tag jasktv-exo): created/changed/
        // destroyed should be rare (open/close/rotation); per-frame churn here would mean
        // surface reallocs (e.g. codec reconfiguration storms), as opposed to OEM codec logging.
        surfaceView.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(holder: SurfaceHolder) {
                runCatching { Log.i("jasktv-exo", "surface created ${holder.surfaceFrame.width()}x${holder.surfaceFrame.height()}") }
            }

            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                runCatching { Log.i("jasktv-exo", "surface changed ${width}x$height fmt=$format") }
            }

            override fun surfaceDestroyed(holder: SurfaceHolder) {
                runCatching { Log.i("jasktv-exo", "surface destroyed") }
            }
        })
    }

    private data class Request(
        val gen: Int,
        val url: String,
        val userAgent: String,
        val startMs: Long,
        val isLive: Boolean,
        val audioLang: String,
        val subsMode: Int,
        val headers: String,
        val fill: Boolean,
    )

    private val bytesLoaded = AtomicLong()
    // The status the last request was refused with; 0 once one is answered.
    @Volatile private var refusedWith = 0
    private val held = HeldFilm()
    private val memory = PlayerMemory(context)
    @Volatile private var film = false // whether Rust holds the current item
    private val frameClock = FrameClock()

    // The current item's; each item gets a new one, so what is still loading of the last one can't answer for it.
    @Volatile private var loadRate = LoadRate(live = false, { 0L }) {}

    private val httpClient: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(15, TimeUnit.SECONDS)
        .readTimeout(30, TimeUnit.SECONDS)
        .build()

    private val httpFactory = OkHttpDataSource.Factory(httpClient).apply {
        setDefaultRequestProperties(mapOf("User-Agent" to DEFAULT_USER_AGENT))
        setTransferListener(object : androidx.media3.datasource.TransferListener {
            override fun onTransferInitializing(source: androidx.media3.datasource.DataSource, dataSpec: androidx.media3.datasource.DataSpec, isNetwork: Boolean) = Unit
            override fun onTransferStart(source: androidx.media3.datasource.DataSource, dataSpec: androidx.media3.datasource.DataSpec, isNetwork: Boolean) { refusedWith = 0 }
            override fun onBytesTransferred(source: androidx.media3.datasource.DataSource, dataSpec: androidx.media3.datasource.DataSpec, isNetwork: Boolean, bytesTransferred: Int) {
                bytesLoaded.addAndGet(bytesTransferred.toLong())
            }
            override fun onTransferEnd(source: androidx.media3.datasource.DataSource, dataSpec: androidx.media3.datasource.DataSpec, isNetwork: Boolean) = Unit
        })
    }

    private val dataSourceFactory: androidx.media3.datasource.DataSource.Factory =
        DefaultDataSource.Factory(context, httpFactory).let { other ->
            androidx.media3.datasource.DataSource.Factory {
                ProviderSource(held, other.createDataSource()) { bytesLoaded.addAndGet(it.toLong()) }
            }
        }

    // Same policy as PlayerController: providers under load answer 403/429/5xx for a few
    // seconds and then serve fine; 401/404 will not fix themselves, so never retry those.
    private val loadErrorPolicy = object : DefaultLoadErrorHandlingPolicy() {
        override fun getRetryDelayMsFor(info: LoadErrorHandlingPolicy.LoadErrorInfo): Long {
            // remote.rs has already waited out a busy provider and made lost connections again.
            if (held.number(info.loadEventInfo.dataSpec.uri.toString()) != 0L) return C.TIME_UNSET
            val statusCode =
                (info.exception as? HttpDataSource.InvalidResponseCodeException)?.responseCode
            refusedWith = statusCode ?: 0
            Log.i("jasktv-exo", "load failed http=$refusedWith ${info.exception.javaClass.simpleName} try=${info.errorCount}")
            // What isn't a stream at all won't become one; what was refused has another behind it.
            if (starting() && (statusCode == 403 || statusCode == 405 || super.getRetryDelayMsFor(info) == C.TIME_UNSET)) return C.TIME_UNSET
            return when (statusCode) {
                401, 404, 409, 410 -> C.TIME_UNSET
                // Its one connection is still taken, often by the one a skip has just closed, which it can take it 20
                // seconds to notice: ask again soon and often, so the picture is back as soon as it does.
                // The codes of rust/engine/src/codes.rs (`taken`).
                429, 456, 458, 460, 503, 509 -> if (info.errorCount > MAX_BUSY_RETRIES) C.TIME_UNSET else minOf(500L * info.errorCount, 2_000L)
                403, 405, 500, 502, 504 -> backoffFor(info.errorCount)
                null -> backoffFor(info.errorCount) // network blips
                else -> if (info.errorCount > MAX_LOAD_RETRIES) C.TIME_UNSET else super.getRetryDelayMsFor(info)
            }
        }

        // The longest any of them waits; the rest stop sooner, by TIME_UNSET above.
        override fun getMinimumLoadableRetryCount(dataType: Int): Int = MAX_BUSY_RETRIES

        private fun backoffFor(errorCount: Int): Long =
            if (errorCount > (if (starting()) START_RETRIES else MAX_LOAD_RETRIES)) C.TIME_UNSET
            else minOf(INITIAL_BACKOFF_MILLIS * (1L shl (errorCount.coerceAtLeast(1) - 1)), MAX_BACKOFF_MILLIS)
    }

    private val trackSelector = DefaultTrackSelector(context).apply {
        parameters = buildUponParameters()
            .setPreferredTextLanguage(AppLanguage.locale(context).language)
            .setSelectUndeterminedTextLanguage(true)
            .build()
    }

    private var player: ExoPlayer? = null
    // Audio focus is requested only while this host is the audible pane; changing the flag at
    // runtime goes through setAudioAttributes (Media3 abandons focus when the flag turns false).
    private val audioAttributes = androidx.media3.common.AudioAttributes.Builder()
        .setUsage(C.USAGE_MEDIA)
        .setContentType(C.CONTENT_TYPE_MOVIE)
        .build()
    // A new host is silent until an open or a sound change says otherwise, so a silent open in a fresh slot
    // never clears another slot's subtitle (Subtitles.show is process-wide).
    private var audible = false
    private var focusHandled = false
    private var volume = 1f
    // The slot's generation fence lives in JaskActivity so a close before the first open is kept.
    private var currentGen = 0
    // Latest cues of this generation, for replaying when the pane becomes the chosen one.
    private val cueLatch = CueLatch<CueGroup>()
    private var surfaceOverlay = false

    @Volatile private var currentRequest: Request? = null
    private var failures = 0

    // Whether this item was ever ready to play, and since when it is since it was last set going (0: not yet).
    @Volatile private var began = false
    private var readyAt = 0L

    /** A live stream being opened: there may be others to try, so nothing is waited for long. */
    private fun starting() = currentRequest?.isLive == true && !began

    // ExoPlayer plays only once every track it plays has something to give, and says nothing of which it waits for.
    private var pictureReady = false
    private var soundReady = false
    private var soundless = false // played without its sound, which never came or can't be played
    private var soundAwaited = 0

    /**
     * A live stream can have a sound track with nothing in it, or timed long before the picture: ExoPlayer waits for that
     * for good, a picture up and a minute loaded (2026-12-29). After two seconds of it the picture plays without.
     */
    private fun watchForSound(p: ExoPlayer) {
        val waits = currentRequest?.isLive == true && (readyAt == 0L || soundless) && firstFrame && pictureReady && !soundReady &&
            p.playbackState == Player.STATE_BUFFERING && p.totalBufferedDuration >= SOUND_AHEAD_MILLIS &&
            mediaTracks.isTypeSelected(C.TRACK_TYPE_AUDIO)
        if (!waits) { soundAwaited = 0; return }
        if (++soundAwaited * PUBLISH_MILLIS < SOUND_WAIT_MILLIS) return
        soundAwaited = 0
        Log.w("jasktv-exo", "its sound never came, played without: ${readiness(p)}")
        soundless = true
        applySound(p)
    }

    private fun applySound(p: ExoPlayer) {
        p.trackSelectionParameters = p.trackSelectionParameters.buildUpon().setTrackTypeDisabled(C.TRACK_TYPE_AUDIO, soundless).build()
    }

    /** What it waits for and has, for the log: parts of the sound read, handed on, and passed over as before the picture. */
    private fun readiness(p: ExoPlayer): String {
        val sound = p.audioDecoderCounters
        return "picture=${if (pictureReady) "ready" else "waits"} sound=${if (soundless) "off" else if (soundReady) "ready" else "waits"}" +
            " read=${sound?.queuedInputBufferCount ?: 0} out=${sound?.renderedOutputBufferCount ?: 0} skipped=${sound?.skippedOutputBufferCount ?: 0}" +
            " ahead=${p.totalBufferedDuration} loading=${p.isLoading} refused=$refusedWith"
    }

    /** Whether it is the sound that can't be played. */
    private fun isSound(error: PlaybackException): Boolean =
        error is ExoPlaybackException && error.type == ExoPlaybackException.TYPE_RENDERER && error.rendererIndex != C.INDEX_UNSET &&
            player?.getRendererType(error.rendererIndex) == C.TRACK_TYPE_AUDIO

    private var waitingSince = 0L
    private var firstFrame = false

    // A live channel can be "on" and send black, picture after picture. Its first ones are looked at, small, once a
    // second: one with something in it settles it, five of one colour are black.
    private var black = false
    private var blackSeen = 0
    private val lookForBlack = object : Runnable {
        override fun run() {
            val tune = currentGen
            val holder = surfaceView.holder
            if (!firstFrame || black || currentRequest?.isLive != true || !holder.surface.isValid || surfaceView.width == 0) return
            val small = Bitmap.createBitmap(64, 36, Bitmap.Config.ARGB_8888)
            val asked = runCatching {
                PixelCopy.request(surfaceView, small, { result ->
                    val flat = result == PixelCopy.SUCCESS && oneColour(small)
                    small.recycle()
                    if (tune == currentGen && flat) {
                        blackSeen++
                        if (blackSeen >= 5) { black = true; publishSnapshot() } else handler.postDelayed(this, 1000)
                    }
                }, handler)
            }
            if (asked.isFailure) small.recycle()
        }
    }

    private fun oneColour(b: Bitmap): Boolean {
        val px = IntArray(b.width * b.height).also { b.getPixels(it, 0, b.width, 0, 0, b.width, b.height) }
        var sum = 0.0
        var squares = 0.0
        for (c in px) {
            val v = 0.299 * (c shr 16 and 255) + 0.587 * (c shr 8 and 255) + 0.114 * (c and 255)
            sum += v
            squares += v * v
        }
        val mean = sum / px.size
        return squares / px.size - mean * mean < 4.0
    }

    private fun watchForBlack() {
        handler.removeCallbacks(lookForBlack)
        black = false
        blackSeen = 0
    }

    // The user's current play intent, so a tune (playRequest) applies it instead of always
    // forcing play: a pause issued before/during open (or before an error restart) survives.
    // A hold (PiP, background) is separate and keeps playback off through opens and restarts.
    private val gate = PlayGate()

    // HDR kind from the decoder's output MediaFormat (frame-metadata listener below): the
    // container Format.colorInfo is often null (MKV/MP4/TS without colr), while the codec
    // output carries the real transfer. 0 none, 1 PQ (incl. DV/HDR10+ static-info fallback),
    // 2 HLG. Written on the playback thread, read in publishSnapshot on the main thread.
    @Volatile private var outputHdr = 0

    private var manualText = false

    // Last cue count seen, for the transition-only cue log (0<->N), reset per tune.
    private var lastCueCount = -1
    private var mediaTracks: Tracks = Tracks.EMPTY

    @Volatile private var snapshot = ""
    @Volatile private var tracksText = ""

    @Volatile private var errorText = ""
    @Volatile private var errorCode = 0

    // The video format's ColorInfo as published for the snap log: some containers (MPEG-TS
    // HEVC) leave it null even when the decoder outputs HDR, which the log line will show.
    @Volatile private var diagColor = "null"

    /** The snapshot line Rust parses (src/exo.rs `Snapshot`); "" until the first publish. */
    val snapshotText: String get() = snapshot

    /** The track list Rust parses (android.rs `exo_tracks`); "" for none. */
    val tracksString: String get() = tracksText

    // ~5 s verification-line counter (every 25th 200 ms publish while a request is active).
    private var diagTicks = 0

    private val publishRunnable = object : Runnable {
        override fun run() {
            publishSnapshot()
            if (currentRequest != null) {
                player?.let { watchForSound(it) }
                if (++diagTicks % 25 == 0) {
                    // No URL/headers here: the snapshot line carries position/buffer/sizes/
                    // counters/codecs only, for correlating with device logcat (tag jasktv-exo).
                    runCatching { Log.i("jasktv-exo", "snap $snapshot colorInfo=$diagColor ${player?.let { readiness(it) }}") }
                }
                handler.postDelayed(this, PUBLISH_MILLIS)
            }
        }
    }

    private val restartRunnable = Runnable {
        val req = currentRequest ?: return@Runnable
        val p = player ?: return@Runnable
        if (req.gen != currentGen) return@Runnable
        playRequest(p, req)
    }

    // ---------------------------------------------------------------------------------------------------
    // Commands (main thread only; the JaskActivity statics post here).

    fun open(
        gen: Int, url: String, userAgent: String, startMs: Long, isLive: Boolean, audioLang: String, subsMode: Int, headers: String,
        fill: Boolean, audible: Boolean, volume: Float,
    ) {
        if (!fence.open(gen)) {
            Log.i("jasktv-exo", "open rejected gen=$gen (closed/outdated)")
            return
        }
        // The initial sound state must be in place before prepare: a silent pane must not ask
        // for audio focus, or it would take it from the chosen pane while buffering.
        val wasAudible = this.audible
        this.audible = audible
        this.volume = if (volume.isNaN()) 0f else volume.coerceIn(0f, 1f)
        cueLatch.clear()
        pictureCues = emptyList()
        if (wasAudible && !audible) pictureCues = Subtitles.show(0, emptyList(), 0L)
        fitPictures()
        subtitles.reset()
        handler.removeCallbacks(restartRunnable)
        // Generation/request/error state first, so even a player-build failure publishes a
        // gen-tagged error snapshot below instead of leaving Rust waiting out its timeout.
        currentGen = gen
        failures = 0
        began = false
        soundless = false
        manualText = false
        gate.opened()
        firstFrame = false
        errorText = ""
        errorCode = 0
        bytesLoaded.set(0)
        val req = Request(gen, url, userAgent, startMs, isLive, audioLang, subsMode, headers, fill)
        currentRequest = req
        Log.i("jasktv-exo", "open gen=$gen live=$isLive startMs=$startMs subs=$subsMode")

        val props = mutableMapOf("User-Agent" to userAgent.ifBlank { DEFAULT_USER_AGENT })
        headers.lineSequence().forEach { line ->
            val i = line.indexOf('=')
            if (i > 0) props[line.substring(0, i).trim()] = line.substring(i + 1).trim()
        }
        httpFactory.setDefaultRequestProperties(props)
        trackSelector.parameters = trackSelector.buildUponParameters()
            .setPreferredAudioLanguage(audioLang.takeIf { it.isNotBlank() })
            .setPreferredTextLanguage(if (subsMode == 1 || subsMode == 2) "en" else AppLanguage.locale(context).language)
            .setSelectUndeterminedTextLanguage(true)
            .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, subsMode == 0)
            .build()

        val p = ensurePlayer()
        if (p == null) {
            publishSnapshot()
            startPublisher()
            return
        }
        // Set the requested sound state now, before playRequest prepares: audible panes take
        // focus, silent ones stay at zero volume with focus handling off.
        applyAudio(p, audible)
        // Per-open preferences/state: push the freshly built selector parameters to the player
        // (this also drops any stale track overrides from the previous item) and reset speed.
        // Speed is reset here only, so error restarts in playRequest keep the user's speed.
        p.trackSelectionParameters = trackSelector.parameters
        p.setPlaybackSpeed(1f)
        showOverlay()
        playRequest(p, req)
        startPublisher()
    }

    /** Closes [gen] if it is the open generation; returns whether it was. Bounds belong to the layout, not here. */
    fun close(gen: Int): Boolean {
        // Tombstone first, even when stale: a late open(gen) must never resurrect this item.
        // Pruned against the watermark: below-highest generations are rejected regardless.
        fence.close(gen)
        if (currentGen == 0 || gen != currentGen) return false // a newer open already replaced this opener
        currentGen = 0
        currentRequest = null
        failures = 0
        manualText = false
        firstFrame = false
        errorText = ""
        errorCode = 0
        cueLatch.clear()
        handler.removeCallbacks(restartRunnable)
        muteNow()
        player?.stop()
        player?.clearMediaItems()
        mediaTracks = Tracks.EMPTY
        tracksText = ""
        hideOverlay()
        publishSnapshot()
        return true
    }

    // Mutating commands carry the caller's generation: a stale opener's play/seek/track/volume
    // must not land on the current item (recovery/reopen overlap). Rust threads its generation
    // through every call; pause_now uses the currently open generation.
    fun setPlaying(gen: Int, on: Boolean) {
        if (gen != currentGen) return
        gate.setWant(on)
        player?.playWhenReady = gate.playWhenReady
        publishSnapshot()
    }

    /** Pauses while the display changes mode, leaving the user's own play or pause as it was. */
    fun holdForSwitch() {
        player?.playWhenReady = false
        publishSnapshot()
    }

    /** Holds or releases the pane while the app is out of sight or in picture in picture; user intent is untouched. */
    fun setHeld(on: Boolean) {
        if (!gate.setHeld(on)) return
        player?.playWhenReady = gate.playWhenReady
        publishSnapshot()
    }

    /** Raises or lowers this host's video surface on the window's media layer (RuneView stays above both). */
    fun setSurfaceOverlay(on: Boolean) {
        if (surfaceOverlay == on) return
        surfaceOverlay = on
        // SurfaceView applies the sublayer on its next surface update; keep the view and surface attached.
        surfaceView.setZOrderMediaOverlay(on)
        surfaceView.requestLayout()
        surfaceView.invalidate()
    }

    /** Sets this pane's PlayerMemory caps, counted inside its share of the playback-memory budget (Rust calls this). */
    fun setMemoryLimits(limits: ExoMemoryLimits) {
        memory.setLimits(limits.wifiAlone, limits.wifiBeside, limits.wifiTotal, limits.mobileAlone, limits.mobileBeside, limits.mobileTotal)
    }

    /** Whether this slot currently has an item (open, playing or paused). */
    fun hasItem(): Boolean = currentRequest != null

    /** Whether [gen] is the open generation of this slot. */
    fun isCurrent(gen: Int): Boolean = currentGen != 0 && gen == currentGen

    fun seek(gen: Int, ms: Long) {
        val p = player ?: return
        if (gen != currentGen) return
        // Don't gate on isCurrentMediaItemSeekable: ExoPlayer queues seeks while
        // preparing/buffering pre-ready, so a seek issued right after open still lands.
        // With no media item there is nothing to seek in.
        if (p.currentMediaItem == null) return
        // One press goes at once. More right behind it are gathered into the last: each skip outside what is in memory
        // is a new connection, and a provider that allows one refuses a string of them.
        val now = android.os.SystemClock.uptimeMillis()
        val soon = now - lastSeek < SEEK_SETTLE_MILLIS
        lastSeek = now
        handler.removeCallbacks(seekRunnable)
        seekTarget = ms.coerceAtLeast(0L)
        seekGen = gen
        if (soon) handler.postDelayed(seekRunnable, SEEK_SETTLE_MILLIS) else seekRunnable.run()
    }

    private var lastSeek = 0L
    private var seekTarget = 0L
    private var seekGen = 0
    private val seekRunnable = Runnable {
        val p = player ?: return@Runnable
        if (seekGen != currentGen || p.currentMediaItem == null) return@Runnable
        p.seekTo((seekTarget - liveStart(p)).coerceAtLeast(0L))
        publishSnapshot()
    }

    fun setSpeed(gen: Int, speed: Float) {
        val p = player ?: return
        if (gen != currentGen) return
        if (speed > 0f) p.setPlaybackSpeed(speed)
        publishSnapshot()
    }

    fun setVolume(gen: Int, volume: Float) {
        if (gen != currentGen) return
        this.volume = if (volume.isNaN()) 0f else volume.coerceIn(0f, 1f)
        if (audible) player?.volume = audioTargetFor(true, this.volume).volume
    }

    /** Sound only for the chosen pane: audible ones take audio focus and their volume; others mute and let focus go. */
    fun setAudible(gen: Int, on: Boolean, volume: Float) {
        if (gen != currentGen) return
        this.volume = if (volume.isNaN()) 0f else volume.coerceIn(0f, 1f)
        val was = audible
        if (on) {
            applyAudio(player, true)
            // Switching to this pane replays the cues that came while it was silent.
            if (!was) replayCues()
        } else {
            muteNow()
        }
    }

    /** Drops sound and focus before another pane is chosen; the cue cache is kept for replay. */
    fun muteForOther() {
        if (currentGen == 0 || !audible) return
        muteNow()
    }

    private fun muteNow() {
        val was = audible
        applyAudio(player, false)
        if (was) {
            // Clear the old chosen pane's picture and text at once, not at its next cue.
            pictureCues = Subtitles.show(0, emptyList(), 0L)
            fitPictures()
        }
    }

    private fun replayCues() {
        val group = runCatching { player?.currentCues }.getOrNull() ?: cueLatch.cached
        if (group != null) {
            cueLatch.heard(group)
            showCues(group.cues, group.presentationTimeUs)
        } else {
            showCues(emptyList(), 0L)
        }
    }

    private fun applyAudio(p: ExoPlayer?, on: Boolean) {
        audible = on
        if (p == null) return
        val target = audioTargetFor(on, volume)
        if (focusHandled != target.focus) {
            p.setAudioAttributes(audioAttributes, target.focus)
            focusHandled = target.focus
        }
        p.volume = target.volume
    }

    /** Closes whatever item this slot has open, keeping the host attached and its player warm. */
    fun closeCurrent() {
        if (currentGen != 0) close(currentGen)
    }

    fun setFill(gen: Int, fill: Boolean) {
        if (gen != currentGen) return
        // Remember it on the request so an error restart reapplies the toggled value.
        currentRequest = currentRequest?.copy(fill = fill)
        applyFill(fill)
    }

    fun setSubtitles(gen: Int, laterMs: Int, scale: Float, lift: Float, clear: Float) {
        if (gen != currentGen) return
        subtitles.laterUs = laterMs * 1000L
        subtitles.scale = scale
        subtitles.lift = lift
        subtitles.clear = clear
        fitPictures()
    }

    private fun showCues(cues: List<Cue>, atUs: Long) {
        // Only the audible pane hands its text to Rune or draws its pictures; silent panes stay clean.
        if (!audible) {
            if (pictureCues.isNotEmpty()) { pictureCues = emptyList(); fitPictures() }
            return
        }
        pictureCues = Subtitles.show(currentGen, cues, atUs)
        fitPictures()
    }

    private fun rememberCues(group: CueGroup) {
        cueLatch.heard(group)
        // Only the audible pane draws; a silent pane keeps its latest group for selection replay.
        if (audible) showCues(group.cues, group.presentationTimeUs)
    }

    private fun fitPictures() {
        // The controls are measured from the foot of the screen, the subtitles from that of the picture.
        val tall = subtitleView.height
        val under = height - tall - ((subtitleView.layoutParams as? FrameLayout.LayoutParams)?.topMargin ?: 0)
        val clear = if (tall > 0) ((subtitles.clear * height - under) / tall).coerceAtLeast(0f) else 0f
        subtitleView.setCues(pictureCues.map { Subtitles.fitted(it, subtitles, clear) })
    }

    private fun applyFill(fill: Boolean) {
        // ZOOM crops to fill preserving aspect (the Settings "fill"); FIT letterboxes.
        videoLayout.resizeMode =
            if (fill) AspectRatioFrameLayout.RESIZE_MODE_ZOOM else AspectRatioFrameLayout.RESIZE_MODE_FIT
    }

    fun selectTrack(gen: Int, kind: Int, groupIndex: Int, index: Int) {
        val p = player ?: return
        if (gen != currentGen) return
        val type = when (kind) {
            1 -> C.TRACK_TYPE_AUDIO
            2 -> C.TRACK_TYPE_TEXT
            else -> return
        }
        if (groupIndex < 0) {
            // Off (the UI offers Off only for subtitles).
            if (type == C.TRACK_TYPE_TEXT) {
                manualText = true
                p.trackSelectionParameters = p.trackSelectionParameters.buildUpon()
                    .clearOverridesOfType(type)
                    .setTrackTypeDisabled(type, true)
                    .build()
            }
            publishSnapshot()
            return
        }
        val group = mediaTracks.groups.filter { it.type == type }.getOrNull(groupIndex) ?: return
        if (type == C.TRACK_TYPE_TEXT) manualText = true
        p.trackSelectionParameters = p.trackSelectionParameters.buildUpon()
            .setOverrideForType(TrackSelectionOverride(group.mediaTrackGroup, index))
            .setTrackTypeDisabled(type, false)
            .build()
        publishSnapshot()
    }

    /** Activity destroy (main thread): release the player; the views go with the activity. */
    fun release() {
        handler.removeCallbacksAndMessages(null)
        currentGen = 0
        currentRequest = null
        cueLatch.clear()
        player?.let { applyAudio(it, false) }
        player?.release()
        player = null
        focusHandled = false
        audible = false
    }

    // ---------------------------------------------------------------------------------------------------
    // Player setup and lifecycle.

    private fun ensurePlayer(): ExoPlayer? {
        player?.let { return it }
        val created = try {
            buildPlayer()
        } catch (t: Throwable) {
            Log.e("jasktv-exo", "ExoPlayer build failed", t)
            errorText = DEVICE_ERROR + Strings.exoUnavailable(context)
            // Decoder-init code: Rust reports this unsupported error directly, without retries.
            errorCode = PlaybackException.ERROR_CODE_DECODER_INIT_FAILED
            null
        }
        player = created
        return created
    }

    private fun buildPlayer(): ExoPlayer {
        val p = ExoPlayer.Builder(context, SubtitleRenderers(context, subtitles))
            .setSeekBackIncrementMs(SEEK_INCREMENT_MILLIS)
            .setSeekForwardIncrementMs(SEEK_INCREMENT_MILLIS)
            .setMediaSourceFactory(
                KeepingSources(
                    DefaultMediaSourceFactory(dataSourceFactory, RateWatchingExtractors { loadRate })
                        .setSubtitleParserFactory(SubtitleParsers())
                        .setLoadErrorHandlingPolicy(loadErrorPolicy),
                ) { loadRate },
            )
            .setTrackSelector(trackSelector)
            .setLoadControl(
                memory.loadControl(
                    MIN_BUFFER_MILLIS,
                    MAX_BUFFER_MILLIS,
                    BUFFER_FOR_PLAYBACK_MILLIS,
                    BUFFER_FOR_PLAYBACK_AFTER_REBUFFER_MILLIS,
                    live = { currentRequest?.isLive == true },
                    film = { film },
                ),
            )
            .build()
        // Audio focus: duck/pause with other apps instead of talking over them. Silent panes are
        // built with focus handling off and volume zero so prepare never asks for focus.
        p.setAudioAttributes(audioAttributes, audible)
        focusHandled = audible
        p.volume = audioTargetFor(audible, volume).volume
        // Headphones pulled out: the room doesn't get to hear it. A TV's sound goes another way.
        if ((resources.configuration.uiMode and Configuration.UI_MODE_TYPE_MASK) != Configuration.UI_MODE_TYPE_TELEVISION) p.setHandleAudioBecomingNoisy(true)
        p.setVideoSurfaceView(surfaceView)
        p.setVideoFrameMetadataListener { presentationTimeUs, _, _, outputFormat ->
            frameClock.frame(presentationTimeUs)
            if (outputFormat != null) {
                val ci = MediaFormatUtil.getColorInfo(outputFormat)
                // Static-info PQ fallback only for a genuinely unspecified transfer (null/0,
                // Media3 has no UNSPECIFIED constant): an SDR transfer (e.g. 3=SMPTE170M) with
                // a static-info buffer present is still SDR, never HDR.
                val newHdr = hdrKind(ci?.colorTransfer, ci?.hdrStaticInfo != null)
                if (newHdr != outputHdr) {
                    outputHdr = newHdr
                    Log.i("jasktv-exo", "output hdr=$newHdr transfer=${ci?.colorTransfer} space=${ci?.colorSpace} static=${ci?.hdrStaticInfo != null}")
                }
            }
        }
        p.addAnalyticsListener(object : AnalyticsListener {
            override fun onRendererReadyChanged(eventTime: AnalyticsListener.EventTime, rendererIndex: Int, rendererTrackType: Int, isRendererReady: Boolean) {
                when (rendererTrackType) {
                    C.TRACK_TYPE_VIDEO -> pictureReady = isRendererReady
                    C.TRACK_TYPE_AUDIO -> soundReady = isRendererReady
                }
            }
        })
        p.addListener(object : Player.Listener {
            override fun onTracksChanged(tracks: Tracks) {
                mediaTracks = tracks
                tracksText = buildTracks(tracks)
                applySubsMode(tracks)
                publishSnapshot()
                Log.i(
                    "jasktv-exo",
                    "tracks text=${tracks.groups.count { it.type == C.TRACK_TYPE_TEXT }} sel=${selectedTextLanguage(tracks)}",
                )
            }

            override fun onEvents(player: Player, events: Player.Events) {
                publishSnapshot()
            }

            override fun onPlaybackStateChanged(playbackState: Int) {
                if (playbackState == Player.STATE_BUFFERING && waitingSince == 0L) waitingSince = android.os.SystemClock.elapsedRealtime()
                if (playbackState == Player.STATE_READY) {
                    began = true
                    if (readyAt == 0L) readyAt = android.os.SystemClock.elapsedRealtime()
                    if (waitingSince != 0L) Log.i("jasktv-exo", "waited ${android.os.SystemClock.elapsedRealtime() - waitingSince} ms for the film")
                    waitingSince = 0L
                }
                publishSnapshot()
            }

            override fun onVideoSizeChanged(videoSize: VideoSize) {
                // AspectRatioFrameLayout only letterboxes once a ratio is set (0 = fill the
                // window): without this a 2.4:1 picture fills a 16:9 screen edge to edge.
                videoLayout.setAspectRatio(
                    aspectRatio(videoSize.width, videoSize.height, videoSize.pixelWidthHeightRatio)
                )
                publishSnapshot()
            }

            override fun onRenderedFirstFrame() {
                firstFrame = true
                publishSnapshot()
                if (currentRequest?.isLive == true) { handler.removeCallbacks(lookForBlack); handler.postDelayed(lookForBlack, 1000) }
            }

            override fun onCues(cueGroup: CueGroup) {
                rememberCues(cueGroup)
                // Delivery diagnostic: log only on count transitions (0<->N), never per cue
                // text, so a silent subtitle track is distinguishable from a layout problem.
                val n = cueGroup.cues.size
                if (n != lastCueCount) {
                    lastCueCount = n
                    Log.i("jasktv-exo", "cues n=$n")
                }
            }

            override fun onPlayerError(error: PlaybackException) {
                this@ExoHost.onPlayerError(error)
            }
        })
        return p
    }

    private fun playRequest(p: ExoPlayer, req: Request) {
        // stop() rather than release(): keeps the codec and the surface alive across items.
        // A tune (initial or error restart) is a fresh first frame: Rust's loading() keys off it,
        // so without this reset a restart would look already-loaded while it rebuffers.
        firstFrame = false
        readyAt = 0L
        refusedWith = 0
        soundAwaited = 0
        applySound(p)
        watchForBlack()
        film = held.number(req.url) != 0L
        frameClock.reset() // or the last film's rate would be matched for this one
        loadRate = LoadRate(req.isLive, { if (film) 0L else memory.limit(false) / 3L }) { handler.post { publishSnapshot() } }
        outputHdr = 0
        lastCueCount = -1
        // Same stale-cue guard as close(): a tune must not inherit the previous
        // item's last line while the new one buffers.
        cueLatch.clear()
        showCues(emptyList(), 0L)
        // Until the new video's size arrives on prepare (onVideoSizeChanged) assume 16:9, not the
        // previous item's shape and not "no ratio", which stretches the first picture to the screen; and apply this request's fill preference (restarts keep it).
        videoLayout.setAspectRatio(16f / 9f)
        applyFill(req.fill)
        p.stop()
        p.clearMediaItems()
        mediaTracks = Tracks.EMPTY
        tracksText = ""
        val item = MediaItem.Builder()
            .setUri(req.url)
            .apply {
                if (req.isLive) {
                    setLiveConfiguration(
                        MediaItem.LiveConfiguration.Builder()
                            .setTargetOffsetMs(LIVE_TARGET_OFFSET_MILLIS)
                            // Never faster or slower to get back to it: someone who went back in it means to be there.
                            .setMinPlaybackSpeed(1f)
                            .setMaxPlaybackSpeed(1f)
                            .build(),
                    )
                }
            }
            .build()
        p.setMediaItem(item)
        if (!req.isLive && req.startMs > 0) p.seekTo(req.startMs)
        // Apply the stored intent (fresh opens reset it to true; error restarts keep a pause) and
        // any hold, so a restart or late open during PiP/background never starts sound.
        p.playWhenReady = gate.playWhenReady
        p.prepare()
        publishSnapshot()
    }

    private fun onPlayerError(error: PlaybackException) {
        // One that has played well since starts its count again. Not one that is only ready each time, and fails as it plays.
        if (readyAt != 0L && android.os.SystemClock.elapsedRealtime() - readyAt > PLAYED_WELL_MILLIS) failures = 0
        failures++
        val sound = currentRequest?.isLive == true && isSound(error)
        Log.w("jasktv-exo", "error ${error.errorCodeName} http=${httpCode(error)} sound=$sound time=$failures began=$began ${player?.let { readiness(it) }}")
        // Once may be the TV changing its display. Twice, and the picture is better without it than not at all.
        if (sound && failures > 1) soundless = true
        val behind = error.errorCode == PlaybackException.ERROR_CODE_BEHIND_LIVE_WINDOW
        // The restart below opens at the request's position: where it was, not where the film was first opened.
        val at = player?.currentPosition ?: 0L
        if (at > 0) currentRequest = currentRequest?.let { if (it.isLive) it else it.copy(startMs = at) }
        // Silent restarts cover the common provider drop (another device started streaming).
        // Unlike PlayerController this count is NOT reset by the restart itself (bounded at
        // MAX_AUTO_RESTARTS), so a permanently broken stream still surfaces an error to Rust,
        // whose poll then runs recovery instead of spinning here forever.
        // Unsupported-class errors (container/manifest/decoder) skip the restarts entirely:
        // re-preparing the same item cannot fix them, so Rust fails the item directly on the
        // published error code (see isUnsupported). A live stream that was playing is only damaged there, and goes on;
        // one that hasn't begun gives way to the next.
        val again = when {
            sound || behind -> true
            starting() -> false
            else -> !isUnsupported(error) || currentRequest?.isLive == true && readyAt != 0L
        }
        if (currentRequest != null && failures < MAX_AUTO_RESTARTS && again) {
            handler.postDelayed(restartRunnable, if (behind) 0L else AUTO_RESTART_DELAY_MILLIS)
        } else {
            // HTTP status when the cause carries one (Rust's busy detection reads the 5XX:
            // text); otherwise the PlaybackException code itself (see isUnsupported for the
            // code set Rust fails directly).
            errorCode = httpCode(error).let { if (it != 0) it else error.errorCode }
            errorText = describe(error)
        }
        publishSnapshot()
    }

    /** Settings subtitles mode 2 ("English when the audio isn't English"), re-evaluated once
     *  the selected audio track's language is known. A manual pick in the player sticks. */
    private fun applySubsMode(tracks: Tracks) {
        val req = currentRequest ?: return
        if (req.subsMode != 2 || manualText) return
        val p = player ?: return
        val lang = selectedAudioLanguage(tracks)?.lowercase(Locale.ROOT)
        val englishAudio = lang == "en" || lang == "eng"
        p.trackSelectionParameters = p.trackSelectionParameters.buildUpon()
            .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, englishAudio)
            .build()
    }

    private fun selectedLanguage(tracks: Tracks, type: Int): String? {
        for (group in tracks.groups) {
            if (group.type != type) continue
            for (i in 0 until group.length) {
                if (group.isTrackSelected(i)) return group.getTrackFormat(i).language
            }
        }
        return null
    }

    private fun selectedAudioLanguage(tracks: Tracks): String? = selectedLanguage(tracks, C.TRACK_TYPE_AUDIO)

    private fun selectedTextLanguage(tracks: Tracks): String? = selectedLanguage(tracks, C.TRACK_TYPE_TEXT)

    // Keep the subtitle view's bounds on the visible picture rect: in FIT that is the centered
    // letterboxed rect (cues at the picture's bottom, above the black bar, not buried under
    // Rune's bottom controls); in ZOOM it is the center-cropped window area (cues stay
    // on-screen for tall-aspect fills too). Plain FrameLayout margins on this host — standard
    // semantics, unlike AspectRatioFrameLayout's custom child layout.
    private fun updateSubtitleBounds() {
        val windowH = height
        if (windowH <= 0 || videoLayout.height <= 0) return
        val visTop = maxOf(0, videoLayout.top)
        val visBottom = minOf(windowH, videoLayout.top + videoLayout.height)
        if (visBottom <= visTop) return
        val lp = subtitleView.layoutParams as? FrameLayout.LayoutParams ?: return
        val bottom = windowH - visBottom
        if (lp.topMargin != visTop || lp.bottomMargin != bottom) {
            lp.topMargin = visTop
            lp.bottomMargin = bottom
            subtitleView.layoutParams = lp
            subtitleView.requestLayout()
        }
    }

    // ---------------------------------------------------------------------------------------------------
    // Snapshot / track publication (format parsed in clients/rune/src/exo.rs).

    private val livePeriod = Timeline.Period()

    /**
     * When the window of a live stream begins, on a clock that doesn't move: ExoPlayer counts from the window's start, which
     * moves along as its oldest pieces are let go. 0 for anything else.
     */
    private fun liveStart(p: ExoPlayer): Long {
        if (currentRequest?.isLive != true) return 0
        val all = p.currentTimeline
        val at = p.currentPeriodIndex
        return if (all.isEmpty || at >= all.periodCount) 0 else -all.getPeriod(at, livePeriod).positionInWindowMs
    }

    private fun publishSnapshot() {
        val p = player
        if (p == null) {
            // No player (build failed): still carry this generation + the error, so Rust sees a
            // live snapshot with failed() text instead of waiting for its open timeout.
            snapshot = "$currentGen|0|-1|0|1|0|0|0|0|0|0|0|0|0|0|1000|0|0|0|$errorCode|${sanitize(errorText)}||"
            return
        }
        val v = p.videoFormat
        val a = p.audioFormat
        val counters = p.videoDecoderCounters
        val dur = p.duration
        val liveFrom = liveStart(p)
        val kept = film && currentRequest?.isLive == true && dur != C.TIME_UNSET && p.isCurrentMediaItemDynamic
        // Container color info wins when present; otherwise the decoder-output HDR kind
        // (outputHdr), since MKV/MP4/TS often carry no container ColorInfo at all.
        // Container transfer wins when known: PQ/HLG as-is, any other known transfer is SDR
        // (0) even if the output fallback disagrees. Null/0 (unset) defers to outputHdr.
        val hdr = when (val ct = v?.colorInfo?.colorTransfer) {
            C.COLOR_TRANSFER_ST2084 -> 1
            C.COLOR_TRANSFER_HLG -> 2
            null, 0 -> outputHdr
            else -> 0
        }
        diagColor = v?.colorInfo?.toString() ?: "null"
        if (film && p.bufferedPosition != C.TIME_UNSET) held.mark(p.currentPosition, p.bufferedPosition, dur, memory.mobile())
        snapshot = listOf(
            currentGen.toString(),
            (p.currentPosition + liveFrom).toString(),
            // A live playlist's window has a length, but the broadcast has none.
            if (dur == C.TIME_UNSET || p.isCurrentMediaItemDynamic) "-1" else dur.toString(),
            if (p.bufferedPosition == C.TIME_UNSET) "0" else (p.bufferedPosition + liveFrom).toString(),
            p.playbackState.toString(),
            if (p.isPlaying) "1" else "0",
            if (p.playWhenReady) "1" else "0",
            if (firstFrame) "1" else "0",
            (v?.width ?: 0).toString(),
            (v?.height ?: 0).toString(),
            hdr.toString(),
            (counters?.renderedOutputBufferCount ?: 0).toString(),
            (counters?.droppedBufferCount ?: 0).toString(),
            (frameClock.rate() * 1000).toInt().toString(),
            ((v?.frameRate?.takeIf { it > 0f } ?: loadRate.rate) * 1000).toInt().toString(),
            (p.playbackParameters.speed * 1000).toInt().toString(),
            bytesLoaded.get().toString(),
            (v?.bitrate ?: 0).toString(),
            (a?.bitrate ?: 0).toString(),
            errorCode.toString(),
            sanitize(errorText),
            sanitize(v?.codecs ?: v?.sampleMimeType ?: ""),
            sanitize(a?.codecs ?: a?.sampleMimeType ?: ""),
            memory.allocator.totalBytesAllocated.toString(),
            memory.limit(film).toString(),
            if (black) "1" else "0",
            (if (kept) liveFrom else 0L).toString(),
            (if (kept) liveFrom + dur else 0L).toString(),
            refusedWith.toString(),
        ).joinToString("|")
    }

    private fun startPublisher() {
        handler.removeCallbacks(publishRunnable)
        handler.post(publishRunnable)
    }

    /** groupIndex counts groups of the same type (the pickers address tracks that way);
     *  kinds are Rust's: 0 video, 1 audio, 2 text. Image/metadata groups are skipped, as in
     *  PlayerController's track conversion. */
    private fun buildTracks(tracks: Tracks): String {
        val seenPerType = mutableMapOf<Int, Int>()
        val lines = mutableListOf<String>()
        for (group in tracks.groups) {
            val kind = when (group.type) {
                C.TRACK_TYPE_VIDEO -> 0
                C.TRACK_TYPE_AUDIO -> 1
                C.TRACK_TYPE_TEXT -> 2
                else -> continue
            }
            val groupIndex = seenPerType[group.type] ?: 0
            seenPerType[group.type] = groupIndex + 1
            for (index in 0 until group.length) {
                val format = group.getTrackFormat(index)
                val lang = format.language ?: ""
                // subs.rs `track_name` calls a subtitle track by its language and what the file calls it.
                var label = if (kind == 2) format.label.orEmpty() else format.label?.takeIf { it.isNotBlank() }
                    ?: languageName(lang).takeIf { it.isNotEmpty() }
                    ?: Strings.exoTrack(context, index.toString())
                if (kind == 1) {
                    val english = when (format.channelCount) {
                        1 -> "Mono"
                        2 -> "Stereo"
                        else -> null
                    }
                    val ch = when (format.channelCount) {
                        1 -> Strings.exoMono(context)
                        2 -> Strings.exoStereo(context)
                        6 -> "5.1"
                        8 -> "7.1"
                        else -> format.channelCount.let { n -> if (n > 0) Strings.exoChannels(context, n.toString()) else "" }
                    }
                    // Files often label their own tracks "Stereo"; don't add it again in any language or case.
                    val present = ch.isNotEmpty() && (label.contains(ch, ignoreCase = true) ||
                        english?.let { label.contains(it, ignoreCase = true) } == true)
                    if (ch.isNotEmpty() && !present) label = "$label · $ch"
                }
                lines += listOf(
                    kind.toString(),
                    groupIndex.toString(),
                    index.toString(),
                    if (group.isTrackSelected(index)) "1" else "0",
                    if (group.isTrackSupported(index)) "1" else "0",
                    sanitize(lang),
                    sanitize(label),
                    // Format.selectionFlags (C.SELECTION_FLAG_*): Rust reads FORCED
                    // for the "· Forced" label suffix; DEFAULT is carried along.
                    format.selectionFlags.toString(),
                    if (kind == 2 && Subtitles.isPicture(format)) "1" else "0",
                ).joinToString("|")
            }
        }
        return lines.joinToString("\n")
    }

    private fun showOverlay() {
        if (visibility != View.VISIBLE) Log.i("jasktv-exo", "overlay show gen=$currentGen")
        visibility = View.VISIBLE
        onOverlay(true)
    }

    private fun hideOverlay() {
        if (visibility == View.VISIBLE) Log.i("jasktv-exo", "overlay hide gen=$currentGen")
        visibility = View.GONE
        onOverlay(false)
    }

    // ---------------------------------------------------------------------------------------------------
    // Error text. Mirrors the Compose app's PlaybackErrors wording, localised through the generated
    // Android strings. 5xx keeps a leading "5XX: <code>" so Rust poll's busy-provider retry recognises it.

    private fun httpCode(error: PlaybackException): Int =
        (error.cause as? HttpDataSource.InvalidResponseCodeException)?.responseCode ?: 0

    /** Errors no amount of re-preparing fixes: the container/manifest format or the device
     *  decoder cannot handle this stream. Published immediately (no silent restarts) with the
     *  PlaybackException code in the snapshot, and Rust fails the item directly. */
    private fun isUnsupported(error: PlaybackException): Boolean = when (error.errorCode) {
        // Unsupported container/manifest/decoder classes fail playback directly.
        PlaybackException.ERROR_CODE_IO_INVALID_HTTP_CONTENT_TYPE,
        PlaybackException.ERROR_CODE_PARSING_CONTAINER_MALFORMED,
        PlaybackException.ERROR_CODE_PARSING_MANIFEST_MALFORMED,
        PlaybackException.ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED,
        PlaybackException.ERROR_CODE_PARSING_MANIFEST_UNSUPPORTED,
        PlaybackException.ERROR_CODE_DECODER_INIT_FAILED,
        PlaybackException.ERROR_CODE_DECODER_QUERY_FAILED,
        PlaybackException.ERROR_CODE_DECODING_FAILED,
        PlaybackException.ERROR_CODE_DECODING_FORMAT_EXCEEDS_CAPABILITIES,
        PlaybackException.ERROR_CODE_DECODING_FORMAT_UNSUPPORTED -> true
        else -> false
    }

    private fun describe(error: PlaybackException): String {
        (error.cause as? HttpDataSource.InvalidResponseCodeException)?.let {
            return when (val code = it.responseCode) {
                401 -> Strings.exoSignInRequired(context)
                403 -> Strings.exoRefused403(context)
                404 -> Strings.exoNotFound404(context)
                405 -> Strings.exoRefused405(context)
                // 5XX-tagged on purpose: Rust poll treats any "5XX" error as provider-busy and
                // retries with backoff instead of failing the play outright.
                429, 456, 458, 460 -> "5XX: $code"
                in 500..599 -> "5XX: $code"
                else -> Strings.exoHttpFailed(context, code.toString())
            }
        }
        if (error.cause is UnknownHostException) return NET_ERROR + Strings.exoCouldNotReach(context)
        if (error.cause is SocketTimeoutException) return TIMEOUT_ERROR + Strings.exoTimedOut(context)
        return when (error.errorCode) {
            PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED,
            PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_TIMEOUT -> NET_ERROR + Strings.exoCouldNotReach(context)

            PlaybackException.ERROR_CODE_IO_INVALID_HTTP_CONTENT_TYPE ->
                Strings.exoNoVideo(context)

            PlaybackException.ERROR_CODE_PARSING_CONTAINER_MALFORMED,
            PlaybackException.ERROR_CODE_PARSING_MANIFEST_MALFORMED ->
                Strings.exoMalformed(context)

            PlaybackException.ERROR_CODE_DECODER_INIT_FAILED,
            PlaybackException.ERROR_CODE_DECODER_QUERY_FAILED ->
                DEVICE_ERROR + Strings.exoNoDecoder(context)

            PlaybackException.ERROR_CODE_DECODING_FORMAT_UNSUPPORTED,
            PlaybackException.ERROR_CODE_DECODING_FAILED,
            PlaybackException.ERROR_CODE_DECODING_FORMAT_EXCEEDS_CAPABILITIES ->
                DEVICE_ERROR + Strings.exoUnsupportedFormat(context)

            PlaybackException.ERROR_CODE_BEHIND_LIVE_WINDOW ->
                Strings.exoBehindLive(context)

            else -> Strings.exoFailed(context, error.errorCodeName)
        }
    }

    private fun sanitize(s: String): String =
        s.replace('|', ' ').replace('\n', ' ').replace('\r', ' ').trim()

    private fun languageName(code: String): String = when (code.lowercase(Locale.ROOT)) {
        "en", "eng" -> Strings.langEnglish(context)
        "es", "spa" -> Strings.langSpanish(context)
        "fr", "fra" -> Strings.langFrench(context)
        "de", "deu" -> Strings.langGerman(context)
        "it", "ita" -> Strings.langItalian(context)
        "pt", "por" -> Strings.langPortuguese(context)
        "ja", "jpn" -> Strings.langJapanese(context)
        "ko", "kor" -> Strings.langKorean(context)
        "zh", "chi", "zho" -> Strings.langChinese(context)
        "ru", "rus" -> Strings.langRussian(context)
        "hi" -> Strings.langHindi(context)
        "ar", "ara" -> Strings.langArabic(context)
        "nl", "nld" -> Strings.langDutch(context)
        "pl", "pol" -> Strings.langPolish(context)
        "sv", "swe" -> Strings.langSwedish(context)
        "und" -> Strings.langUnknown(context)
        else -> code.lowercase(Locale.ROOT)
    }

    private companion object {
        /** Display aspect ratio for `AspectRatioFrameLayout.setAspectRatio`: width over height
         *  corrected by the pixel-width/height ratio; 0 (fill) when any input is unknown. */
        fun aspectRatio(width: Int, height: Int, pixelWidthHeightRatio: Float): Float =
            if (width > 0 && height > 0 && pixelWidthHeightRatio > 0f) {
                // The layout truncates the side it works out. A 3840x1600 film is 2.4, which as a Float is a hair over,
                // so 1920 / 2.4 came out as 799, not 800, and the whole picture was rescaled by a line. Lean the way
                // that rounds up on a 16:9 screen: wider films need their height, narrower ones their width.
                val ratio = width * pixelWidthHeightRatio / height
                if (ratio > 16f / 9f) ratio * (1f - 1e-6f) else ratio * (1f + 1e-6f)
            } else {
                0f
            }

        /** HDR kind from a transfer characteristic: 1 PQ, 2 HLG, 0 SDR/unknown. Static HDR
         *  metadata only counts when the transfer is genuinely unspecified (null/0 — Media3
         *  1.5 has no UNSPECIFIED constant); a known SDR transfer stays 0 even with static
         *  info present. Pure: unit-testable without a device. */
        fun hdrKind(transfer: Int?, hasStaticInfo: Boolean): Int = when {
            transfer == C.COLOR_TRANSFER_ST2084 -> 1
            transfer == C.COLOR_TRANSFER_HLG -> 2
            hasStaticInfo && (transfer == null || transfer == 0) -> 1
            else -> 0
        }

        const val DEFAULT_USER_AGENT = "jaskTV/0.1 (Android)"

        const val SEEK_INCREMENT_MILLIS = 15_000L
        const val INITIAL_BACKOFF_MILLIS = 500L
        const val MAX_BACKOFF_MILLIS = 8_000L
        const val MAX_LOAD_RETRIES = 5
        const val START_RETRIES = 2 // a second and a half
        const val PLAYED_WELL_MILLIS = 30_000L
        const val SOUND_AHEAD_MILLIS = 3_000L
        const val SOUND_WAIT_MILLIS = 2_000L
        const val MAX_BUSY_RETRIES = 16 // about 28 s
        const val SEEK_SETTLE_MILLIS = 300L
        const val MAX_AUTO_RESTARTS = 3
        const val AUTO_RESTART_DELAY_MILLIS = 1_500L
        const val LIVE_TARGET_OFFSET_MILLIS = 10_000L
        const val PUBLISH_MILLIS = 200L

        const val MIN_BUFFER_MILLIS = 15_000
        const val MAX_BUFFER_MILLIS = 60_000
        const val BUFFER_FOR_PLAYBACK_MILLIS = 2_500
        const val BUFFER_FOR_PLAYBACK_AFTER_REBUFFER_MILLIS = 5_000
    }
}

/**
 * The video's frame rate from its frames' own timestamps (called on the playback thread as each
 * frame is about to show), ported from PlayerController's FrameClock: 48 frames of 24 fps span
 * 2000 ms, of 23.976 fps 2002 ms, so the window tells them apart in ~2 s. Each gap is counted in
 * frame steps (a dropped frame is two steps); a jump (seek, channel change, timestamp wrap)
 * starts the window again.
 */
private class FrameClock(private val window: Int = 48) {
    private val stamps = LongArray(window + 1)
    // Reused by compute() (monitor-guarded with stamps/count, like them): allocating the ordered
    // stamps, the gaps and a boxed sorted list per frame once the window fills is needless churn
    // on the playback thread. Fully refilled before every use, so a sorted leftover is never read.
    private val gapsScratch = LongArray(window)
    private var count = 0
    @Volatile private var lastRate = 0f

    @Synchronized fun frame(presentationUs: Long) {
        if (count > 0) {
            val gap = presentationUs - stamps[(count - 1) % stamps.size]
            if (gap <= 0 || gap > 250_000) { count = 0; lastRate = 0f }
        }
        stamps[count % stamps.size] = presentationUs
        count++
        if (count >= stamps.size) lastRate = compute()
    }

    @Synchronized private fun compute(): Float {
        // Same gaps in the same chronological order as before, written straight into the scratch
        // array (walking the ring, no ordered copy). Sorting it in place keeps the median element
        // identical, and the only later gap use is their sum, which is permutation-invariant;
        // the span comes from the ring endpoints (first / prev after the walk), not the scratch.
        val size = stamps.size
        val first = stamps[(count - size) % size]
        var prev = first
        for (i in 0 until gapsScratch.size) {
            val cur = stamps[(count - size + i + 1) % size]
            gapsScratch[i] = cur - prev
            prev = cur
        }
        gapsScratch.sort()
        val step = gapsScratch[gapsScratch.size / 2].toDouble()
        if (step <= 0) return 0f
        var frames = 0L; for (g in gapsScratch) frames += kotlin.math.max(1L, Math.round(g / step))
        val span = prev - first
        return if (span > 0) (frames * 1_000_000.0 / span).toFloat() else 0f
    }

    fun rate(): Float = lastRate

    @Synchronized fun reset() { count = 0; lastRate = 0f }
}

/**
 * The video's frame rate from the file as it loads: what it declares, else its frames' timestamps, which arrive
 * seconds before they show. Frames load in decoding order, so the last few in time may have gaps still to be filled
 * and are left out; Matroska rounds to a millisecond, so it waits for more frames while two standard rates both fit.
 * [found] is called once, on the loading thread.
 */
internal class LoadRate(private val live: Boolean, private val behind: () -> Long, private val found: () -> Unit) {
    private val stamps = LongArray(240)
    private var count = 0
    @Volatile var rate = 0f
        private set

    @Synchronized fun declared(fps: Float) { if (rate == 0f && fps > 0f) settle(fps) }

    /** Loading moved to another place in the file. */
    @Synchronized fun moved() { count = 0; last = Long.MIN_VALUE }

    private var bytes = 0L
    private var timeUs = 0L
    private var last = Long.MIN_VALUE

    /**
     * How much of what was just watched stays in memory, so skipping back plays at once instead of asking the
     * provider again: up to [KEEP_MILLIS], less when that would weigh more than [behind] allows at this file's own
     * size. Nothing of live TV, which can't be skipped through.
     */
    val keepUs: Long get() {
        if (live) return 0
        val heavy = perSecond
        return if (heavy <= 0) UNKNOWN_KEEP_US else minOf(KEEP_MILLIS * 1_000, maxOf(behind() * 1_000_000 / heavy, minOf(KEEP_LEAST_US, behind() * 1_500_000 / heavy)))
    }
    @Volatile private var perSecond = 0L

    private fun weigh(at: Long, size: Int) {
        if (live) return
        bytes += size
        if (last == Long.MIN_VALUE || abs(at - last) > 1_000_000) last = at
        else if (at > last) { timeUs += at - last; last = at }
        if (timeUs > 2_000_000) perSecond = maxOf(1L, (bytes * 1_000_000.0 / timeUs).toLong())
    }

    @Synchronized fun sample(timeUs: Long, size: Int) {
        weigh(timeUs, size)
        if (rate != 0f || count == stamps.size) return
        if (count > 0 && abs(timeUs - stamps[count - 1]) > 1_000_000) count = 0
        stamps[count++] = timeUs
        if (count >= FIRST && (count - FIRST) % 6 == 0) measure(stamps.copyOf(count))?.let { settle(it) }
    }

    private fun settle(fps: Float) { rate = fps; found() }

    companion object {
        const val KEEP_MILLIS = 180_000L
        /** Two ten-second skips back, for which a heavy film may use half the memory. */
        private const val KEEP_LEAST_US = 22_000_000L
        private const val UNKNOWN_KEEP_US = 10_000_000L
        const val REORDERED = 8
        const val FIRST = 49 + REORDERED
        private val STANDARD = doubleArrayOf(23.976, 24.0, 25.0, 29.97, 30.0, 47.952, 48.0, 50.0, 59.94, 60.0)

        /** The one standard rate that fits [stamps] (microseconds, in any order), or null while none or several do. */
        fun measure(stamps: LongArray): Float? {
            stamps.sort()
            val n = stamps.size - REORDERED
            if (n < 2) return null
            val gaps = LongArray(n - 1) { stamps[it + 1] - stamps[it] }
            val span = stamps[n - 1] - stamps[0]
            val step = gaps.sortedArray()[gaps.size / 2].toDouble()
            if (step <= 0 || span <= 0) return null
            var frames = 0L
            for (g in gaps) frames += Math.round(g / step)
            val fps = frames * 1_000_000.0 / span
            val slack = 1_000.0 / span + 0.0001
            return STANDARD.filter { abs(fps - it) / it <= slack }.singleOrNull()?.toFloat()
        }
    }
}

/** Media3's own extractors, telling [current]'s [LoadRate] of the first video track's format and frames. */
@OptIn(UnstableApi::class)
private class RateWatchingExtractors(private val current: () -> LoadRate) : ExtractorsFactory {
    private var inner: ExtractorsFactory = DefaultExtractorsFactory()

    override fun setSubtitleParserFactory(factory: SubtitleParser.Factory): ExtractorsFactory {
        inner = inner.setSubtitleParserFactory(factory)
        return this
    }

    @Suppress("DEPRECATION")
    override fun experimentalSetTextTrackTranscodingEnabled(enabled: Boolean): ExtractorsFactory {
        inner = inner.experimentalSetTextTrackTranscodingEnabled(enabled)
        return this
    }

    override fun createExtractors(): Array<Extractor> = watch(inner.createExtractors())

    override fun createExtractors(uri: android.net.Uri, headers: Map<String, List<String>>): Array<Extractor> =
        watch(inner.createExtractors(uri, headers))

    private fun watch(all: Array<Extractor>): Array<Extractor> {
        val rate = current()
        return Array(all.size) { Watched(all[it], rate) }
    }

    private class Watched(private val inner: Extractor, private val rate: LoadRate) : Extractor by inner {
        override fun getSniffFailureDetails() = inner.sniffFailureDetails
        override fun getUnderlyingImplementation(): Extractor = inner.underlyingImplementation
        override fun init(output: ExtractorOutput) = inner.init(WatchedOutput(output, rate))
        override fun seek(position: Long, timeUs: Long) { rate.moved(); inner.seek(position, timeUs) }
    }

    private class WatchedOutput(private val inner: ExtractorOutput, private val rate: LoadRate) : ExtractorOutput by inner {
        private var video: Pair<Int, TrackOutput>? = null
        override fun track(id: Int, type: Int): TrackOutput {
            val track = inner.track(id, type)
            if (type != C.TRACK_TYPE_VIDEO) return track
            val seen = video ?: Pair(id, WatchedTrack(track, rate) as TrackOutput).also { video = it }
            return if (seen.first == id) seen.second else track
        }
    }

    private class WatchedTrack(private val inner: TrackOutput, private val rate: LoadRate) : TrackOutput by inner {
        override fun format(format: androidx.media3.common.Format) { rate.declared(format.frameRate); inner.format(format) }
        override fun sampleData(input: androidx.media3.common.DataReader, length: Int, allowEndOfInput: Boolean) =
            inner.sampleData(input, length, allowEndOfInput)
        override fun sampleData(data: androidx.media3.common.util.ParsableByteArray, length: Int) = inner.sampleData(data, length)
        override fun sampleMetadata(timeUs: Long, flags: Int, size: Int, offset: Int, cryptoData: TrackOutput.CryptoData?) {
            rate.sample(timeUs, size)
            inner.sampleMetadata(timeUs, flags, size, offset, cryptoData)
        }
    }
}

/**
 * Media3 fixes how much it keeps behind the picture when the player is built; this lets each file keep as much as
 * [LoadRate.keepUs] says, by moving on where the period may be emptied up to.
 */
@OptIn(UnstableApi::class)
private class KeepingSources(private val inner: MediaSource.Factory, private val current: () -> LoadRate) : MediaSource.Factory by inner {
    override fun setLoadErrorHandlingPolicy(policy: LoadErrorHandlingPolicy): MediaSource.Factory {
        inner.setLoadErrorHandlingPolicy(policy)
        return this
    }

    override fun setDrmSessionManagerProvider(provider: androidx.media3.exoplayer.drm.DrmSessionManagerProvider): MediaSource.Factory {
        inner.setDrmSessionManagerProvider(provider)
        return this
    }

    override fun createMediaSource(item: MediaItem): MediaSource = Keeping(inner.createMediaSource(item), current())

    private class Keeping(source: MediaSource, private val rate: LoadRate) : WrappingMediaSource(source) {
        override fun createPeriod(id: MediaSource.MediaPeriodId, allocator: Allocator, startUs: Long): MediaPeriod =
            Period(super.createPeriod(id, allocator, startUs), rate)

        override fun releasePeriod(period: MediaPeriod) = super.releasePeriod((period as Period).inner)
    }

    private class Period(val inner: MediaPeriod, private val rate: LoadRate) : MediaPeriod by inner {
        override fun prepare(callback: MediaPeriod.Callback, positionUs: Long) = inner.prepare(
            object : MediaPeriod.Callback {
                // The player knows this period, not the one inside.
                override fun onPrepared(period: MediaPeriod) = callback.onPrepared(this@Period)
                override fun onContinueLoadingRequested(period: MediaPeriod) = callback.onContinueLoadingRequested(this@Period)
            },
            positionUs,
        )

        /** [positionUs] is already [LoadRate.KEEP_MILLIS] behind the picture. */
        override fun discardBuffer(positionUs: Long, toKeyframe: Boolean) =
            inner.discardBuffer(positionUs + LoadRate.KEEP_MILLIS * 1_000 - rate.keepUs, toKeyframe)
    }
}

/**
 * One slot's generation fence: closes are recorded even before the slot has a host, so a close
 * racing ahead of the first open still stops it. Generations below the highest admitted open
 * are stale and pruned from the tombstone set.
 */
internal class PaneFence {
    private var highest = 0
    private val closed = mutableSetOf<Int>()

    fun close(gen: Int) {
        closed += gen
        closed.removeAll { it < highest }
    }

    fun allows(gen: Int): Boolean = gen !in closed && gen >= highest

    fun open(gen: Int): Boolean {
        if (!allows(gen)) return false
        highest = gen
        closed.removeAll { it < highest }
        return true
    }
}

/** What an open or sound change asks of Media3: output volume and whether it handles audio focus. */
internal data class AudioTarget(val volume: Float, val focus: Boolean)

internal fun audioTargetFor(on: Boolean, volume: Float): AudioTarget {
    val v = if (volume.isNaN()) 0f else volume.coerceIn(0f, 1f)
    return AudioTarget(if (on) v else 0f, on)
}

/** User play intent and a separate hold (PiP, background); a hold never consumes the intent. */
internal class PlayGate {
    var want: Boolean = true
        private set
    var held: Boolean = false
        private set
    val playWhenReady: Boolean get() = want && !held

    /** A fresh open wants to play again, but does not release a hold already in place. */
    fun opened() { want = true }

    fun setWant(on: Boolean) { want = on }

    fun setHeld(on: Boolean): Boolean {
        if (held == on) return false
        held = on
        return true
    }
}

/** The latest subtitle group of a generation, kept across mute so choosing the pane again replays it. */
internal class CueLatch<T> {
    private var latest: T? = null
    val cached: T? get() = latest
    fun heard(cue: T) { latest = cue }
    fun clear() { latest = null }
}

/** Checks for the pure multiview rules above; no device needed. */
internal object ExoHostRulesTest {
    fun closeBeforeFirstOpenRejectsTheLateOpen() {
        val fence = PaneFence()
        fence.close(12)
        check(!fence.allows(12))
        check(!fence.open(12))
        check(fence.open(13))
    }

    fun fencePrunesTombstonesBelowTheWatermark() {
        val fence = PaneFence()
        fence.close(3)
        check(fence.open(4))
        fence.close(2)
        // 2 and 3 are below the watermark; only a new open is allowed, and the old tombstone is gone.
        check(fence.open(5))
        check(!fence.open(4))
    }

    fun silentOpenStartsAtZeroVolumeWithoutFocus() {
        val silent = audioTargetFor(false, 0.7f)
        check(!silent.focus && silent.volume == 0f)
        val heard = audioTargetFor(true, 0.7f)
        check(heard.focus && heard.volume == 0.7f)
    }

    fun holdKeepsPlaybackPausedThroughPlayCommandsAndRestarts() {
        val gate = PlayGate()
        gate.setHeld(true)
        check(!gate.playWhenReady)
        // A Play command during the hold is remembered but does not start playback.
        gate.setWant(true)
        check(!gate.playWhenReady)
        // A fresh open/restart during the hold still stays paused.
        gate.opened()
        check(!gate.playWhenReady)
        // Releasing the hold resumes the remembered intent.
        gate.setHeld(false)
        check(gate.playWhenReady)
        // A user pause before the hold is not undone by releasing it.
        gate.setWant(false)
        gate.setHeld(true)
        gate.setHeld(false)
        check(!gate.playWhenReady)
    }

    fun cueLatchReplaysAfterMuteAndClearsOnTune() {
        val latch = CueLatch<String>()
        latch.heard("line")
        check(latch.cached == "line")
        latch.clear()
        check(latch.cached == null)
    }
}
