package app.jasktv.casttarget

import android.app.Activity
import android.os.Handler
import android.os.Looper
import android.os.Bundle
import android.provider.Settings
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.WindowManager
import android.widget.FrameLayout
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DecoderReuseEvaluation
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.ui.PlayerView
import org.json.JSONArray
import org.json.JSONObject

/**
 * A TV that takes a cast, for trying jaskTV's casting (rust/core/src/tv) where there is no Chromecast. While it is open it is
 * one on the home network: it announces itself, takes a film's address and plays that with this device's own decoder.
 * Google's own apps want a certificate that only Google gives, and won't cast here.
 */
@UnstableApi
class Main : Activity() {
    private lateinit var player: ExoPlayer
    private lateinit var view: PlayerView
    private lateinit var waiting: Waiting
    private lateinit var controls: Controls
    private val main = Handler(Looper.getMainLooper())
    /** Where left and right on the remote are taking the film; it goes there when they rest. */
    private var to: Long? = null
    private val go = Runnable { to?.let { player.seekTo(it) }; to = null; draw() }
    private val tick = object : Runnable { override fun run() { draw(); main.postDelayed(this, 250) } }
    /** Waiting for a film, it leaves the screen to the TV's own screen saver after a while. */
    private val rest = Runnable { awake(false) }
    private var receiver: Receiver? = null
    private var film: Film? = null
    private var name = "Cast target"

    /** What was sent here, until it ends or something else takes its place. */
    private class Film(val id: Int, val session: String, val request: Int, val media: JSONObject) {
        var began = false
        var idle: String? = null
        var format: Format? = null
        var decoder = ""
        var dropped = 0
        var stalls = 0
    }

    override fun onCreate(saved: Bundle?) {
        super.onCreate(saved)
        name = Settings.Global.getString(contentResolver, "device_name")?.takeIf { it.isNotBlank() } ?: android.os.Build.MODEL
        player = ExoPlayer.Builder(this).build()
        view = PlayerView(this).apply { useController = false; this.player = this@Main.player }
        waiting = Waiting(this, name)
        controls = Controls(this, ::toggle) { player.seekTo(it); controls.show(true) }
        setContentView(FrameLayout(this).apply { addView(view); addView(controls); addView(waiting) })
        player.addListener(object : Player.Listener {
            override fun onEvents(p: Player, events: Player.Events) {
                val f = film ?: return
                if (p.playbackState == Player.STATE_READY) { if (!f.began) controls.show(true); f.began = true; waiting.visibility = android.view.View.GONE; draw() }
                if (p.playbackState == Player.STATE_BUFFERING && f.began && events.contains(Player.EVENT_PLAYBACK_STATE_CHANGED)) f.stalls++
                if (p.playbackState == Player.STATE_ENDED) return over(f, "FINISHED")
                if (events.containsAny(Player.EVENT_PLAYBACK_STATE_CHANGED, Player.EVENT_IS_PLAYING_CHANGED, Player.EVENT_POSITION_DISCONTINUITY, Player.EVENT_TRACKS_CHANGED)) tell()
            }
            override fun onPlayerError(e: PlaybackException) {
                val f = film ?: return
                val why = "${e.errorCodeName}: ${e.cause?.message ?: e.message}".take(300)
                if (!f.began) receiver?.tell(f.session, MEDIA, JSONObject().put("type", "LOAD_FAILED").put("requestId", f.request).put("customData", JSONObject().put("why", why)))
                over(f, "ERROR", why)
            }
        })
        player.addAnalyticsListener(object : AnalyticsListener {
            override fun onVideoInputFormatChanged(t: AnalyticsListener.EventTime, format: Format, reuse: DecoderReuseEvaluation?) { film?.format = format; controls.picture(format.width, format.height, format.colorInfo?.colorTransfer == C.COLOR_TRANSFER_ST2084 || format.colorInfo?.colorTransfer == C.COLOR_TRANSFER_HLG) }
            override fun onVideoDecoderInitialized(t: AnalyticsListener.EventTime, decoder: String, at: Long, took: Long) { film?.decoder = decoder }
            override fun onDroppedVideoFrames(t: AnalyticsListener.EventTime, count: Int, ms: Long) { film?.let { it.dropped += count } }
        })
    }

    override fun onStart() {
        super.onStart()
        ready()
        receiver = Receiver(this, name, player.volume.toDouble(), ::heard).also { it.start() }
    }

    override fun onStop() {
        receiver?.stop(); receiver = null
        film = null; player.stop(); ready(); main.removeCallbacksAndMessages(null)
        super.onStop()
    }

    override fun onDestroy() { player.release(); super.onDestroy() }

    override fun onKeyDown(code: Int, e: KeyEvent): Boolean {
        val f = film ?: return super.onKeyDown(code, e)
        when (code) {
            KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, KeyEvent.KEYCODE_SPACE -> if (e.repeatCount == 0) toggle()
            KeyEvent.KEYCODE_MEDIA_PLAY -> player.playWhenReady = true
            KeyEvent.KEYCODE_MEDIA_PAUSE -> player.playWhenReady = false
            KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_MEDIA_REWIND -> move(-1, e.repeatCount)
            KeyEvent.KEYCODE_DPAD_RIGHT, KeyEvent.KEYCODE_MEDIA_FAST_FORWARD -> move(1, e.repeatCount)
            KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_MENU -> {}
            // First the controls go, then the film, and only then the app.
            KeyEvent.KEYCODE_BACK -> { if (controls.shown && player.playWhenReady) controls.show(false) else over(f, "CANCELLED"); return true }
            else -> return super.onKeyDown(code, e)
        }
        controls.show(true)
        return true
    }

    override fun dispatchTouchEvent(e: MotionEvent): Boolean {
        val had = controls.shown
        if (film != null && e.action == MotionEvent.ACTION_DOWN) controls.show(true)
        return if (had || film == null) super.dispatchTouchEvent(e) else true
    }

    private fun toggle() { player.playWhenReady = !player.playWhenReady; draw(); controls.show(true) }

    /** Ten seconds a press; held, ever faster. */
    private fun move(way: Int, held: Int) {
        if (film?.began != true) return
        val step = when { held > 30 -> 60_000L; held > 10 -> 30_000L; else -> 10_000L }
        to = ((to ?: player.currentPosition) + way * step).coerceIn(0, (player.duration.takeIf { it != C.TIME_UNSET } ?: Long.MAX_VALUE) - 1000)
        main.removeCallbacks(go); main.postDelayed(go, 450); draw()
    }

    private fun draw() {
        if (film == null) return
        controls.at(player.currentPosition, player.bufferedPosition, player.duration.takeIf { it != C.TIME_UNSET } ?: 0, player.playWhenReady, to)
    }

    private fun awake(on: Boolean) {
        if (on) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }

    private fun ready(trouble: String? = null) {
        main.removeCallbacks(tick); main.removeCallbacks(go); to = null
        controls.show(false); waiting.ready(trouble)
        awake(true); main.removeCallbacks(rest); main.postDelayed(rest, 20 * 60_000)
    }

    private fun over(f: Film, why: String, more: String? = null) {
        f.idle = why
        tell()
        film = null
        player.stop()
        ready(if (more != null) "This film can’t play here. ($more)" else null)
    }

    private fun tell(request: Int = 0) { film?.let { receiver?.tell(it.session, MEDIA, status(it, request)) } }

    private fun status(f: Film, request: Int): JSONObject {
        val how = when {
            f.idle != null || player.playbackState == Player.STATE_IDLE -> "IDLE"
            player.playbackState == Player.STATE_BUFFERING -> "BUFFERING"
            player.playWhenReady -> "PLAYING"
            else -> "PAUSED"
        }
        val texts = player.currentTracks.groups.filter { it.type == C.TRACK_TYPE_TEXT }
        val media = JSONObject(f.media.toString()).put("tracks", JSONArray(texts.indices.map { JSONObject().put("trackId", it + 1).put("type", "TEXT") }))
        if (player.duration != C.TIME_UNSET) media.put("duration", player.duration / 1000.0)
        val s = JSONObject().put("mediaSessionId", f.id).put("playerState", how).put("currentTime", player.currentPosition / 1000.0).put("playbackRate", 1)
            .put("supportedMediaCommands", 15).put("media", media).put("volume", JSONObject().put("level", player.volume.toDouble()).put("muted", false))
        f.idle?.let { s.put("idleReason", it) }
        // How it really plays here, for whoever is trying something.
        f.format?.let {
            s.put("videoInfo", JSONObject().put("width", it.width).put("height", it.height).put("hdrType", if (it.colorInfo?.colorTransfer == C.COLOR_TRANSFER_ST2084) "hdr10" else "sdr"))
            s.put("customData", JSONObject().put("codec", it.codecs).put("decoder", f.decoder).put("dropped", f.dropped).put("stalls", f.stalls).put("aheadMs", player.totalBufferedDuration))
        }
        return JSONObject().put("type", "MEDIA_STATUS").put("requestId", request).put("status", JSONArray().put(s))
    }

    /** A sender's word to the player, on the main thread. What is answered goes to that sender alone. */
    private fun heard(session: String?, what: JSONObject, answer: (JSONObject) -> Unit) {
        val request = what.optInt("requestId")
        val f = film
        when (what.optString("type")) {
            "GET_STATUS" -> answer(if (f != null) status(f, request) else JSONObject().put("type", "MEDIA_STATUS").put("requestId", request).put("status", JSONArray()))
            "LOAD" -> {
                val media = what.getJSONObject("media")
                film = Film((f?.id ?: 0) + 1, session ?: return, request, media)
                val title = media.optJSONObject("metadata")?.optString("title")?.takeIf(String::isNotBlank) ?: "Film"
                waiting.opening(title); controls.film(title)
                awake(true); main.removeCallbacks(rest); main.removeCallbacks(tick); main.post(tick)
                val url = media.optString("contentUrl").ifBlank { media.optString("contentId") }
                val hls = media.optString("contentType").contains("mpegurl", true) || url.substringBefore('?').endsWith(".m3u8")
                player.trackSelectionParameters = player.trackSelectionParameters.buildUpon().clearOverrides().setTrackTypeDisabled(C.TRACK_TYPE_TEXT, true).build()
                player.setMediaItem(MediaItem.Builder().setUri(url).apply { if (hls) setMimeType(MimeTypes.APPLICATION_M3U8) }.build(), (what.optDouble("currentTime", 0.0) * 1000).toLong())
                player.playWhenReady = what.optBoolean("autoplay", true)
                player.prepare()
            }
            // The sender is getting its film ready.
            "OPENED" -> if (f == null) waiting.opening(null)
            "STOPPED" -> { film = null; player.stop(); ready() }
            "VOLUME" -> player.volume = what.getDouble("level").toFloat()
            else -> {
                if (f == null) return answer(JSONObject().put("type", "INVALID_REQUEST").put("requestId", request))
                when (what.optString("type")) {
                    "PLAY" -> player.playWhenReady = true
                    "PAUSE" -> player.playWhenReady = false
                    "STOP" -> return over(f, "CANCELLED")
                    "SEEK" -> player.seekTo((what.optDouble("currentTime", 0.0) * 1000).toLong())
                    "EDIT_TRACKS_INFO" -> {
                        val on = what.optJSONArray("activeTrackIds")?.optInt(0) ?: 0
                        val group = player.currentTracks.groups.filter { it.type == C.TRACK_TYPE_TEXT }.getOrNull(on - 1)
                        player.trackSelectionParameters = player.trackSelectionParameters.buildUpon().clearOverrides().setTrackTypeDisabled(C.TRACK_TYPE_TEXT, group == null)
                            .apply { if (group != null) addOverride(TrackSelectionOverride(group.mediaTrackGroup, 0)) }.build()
                    }
                    else -> return answer(JSONObject().put("type", "INVALID_REQUEST").put("requestId", request))
                }
                tell(request)
            }
        }
    }
}
