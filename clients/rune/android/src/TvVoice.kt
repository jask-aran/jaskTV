package app.jasktv.rune

import android.content.Context
import android.content.Intent
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.KeyEvent

/**
 * "Alexa, pause" on a Fire TV, which Alexa says through Android's media session
 * (developer.amazon.com/docs/fire-tv/mediasession-api-integration.html). A trial: Amazon's page names Fire OS 5 to 7.
 *
 * There is a session only while the app is in sight with something in its player. Nothing else goes with it (no service, no
 * notification, no lock), so it keeps neither the app nor the film: leaving the app pauses the film as it did without this.
 * What is asked goes to outside.rs `press`, as on a phone. Main thread only.
 */
internal object TvVoice {
    private const val TAG = "jasktv-voice"
    private var session: MediaSession? = null
    private var inSight = false

    /** When the last media key that reached the app's window was pressed: each press has a time of its own. */
    private var pressed = -1L

    /** What plays (outside.rs `sync`); empty when nothing does. */
    fun nowPlaying(context: Context, text: String) {
        val now = PlayerService.read(text)
        if (now == null || !inSight) return end()
        val s = session ?: begin(context) ?: return
        runCatching {
            s.setMetadata(
                MediaMetadata.Builder().putString(MediaMetadata.METADATA_KEY_TITLE, now.title).putString(MediaMetadata.METADATA_KEY_ARTIST, now.detail)
                    .putLong(MediaMetadata.METADATA_KEY_DURATION, if (now.seeks) now.length else -1L).build(),
            )
            s.setPlaybackState(PlayerService.asState(now).build())
        }.onFailure { Log.w(TAG, "Alexa wasn't told", it) }
    }

    /** In sight again. outside.rs says again what plays, now that it can be heard. */
    fun here() { inSight = true }

    fun gone() {
        inSight = false
        end()
    }

    /** A key the app's window has. It has its turn there, and the session leaves it alone. */
    fun key(event: KeyEvent) {
        when (event.keyCode) {
            KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, KeyEvent.KEYCODE_MEDIA_PLAY, KeyEvent.KEYCODE_MEDIA_PAUSE, KeyEvent.KEYCODE_MEDIA_STOP,
            KeyEvent.KEYCODE_MEDIA_NEXT, KeyEvent.KEYCODE_MEDIA_PREVIOUS, KeyEvent.KEYCODE_MEDIA_FAST_FORWARD, KeyEvent.KEYCODE_MEDIA_REWIND,
            KeyEvent.KEYCODE_HEADSETHOOK -> pressed = event.downTime
        }
    }

    private fun begin(context: Context): MediaSession? = runCatching {
        MediaSession(context.applicationContext, "jaskTV").apply {
            setCallback(Asked(), Handler(Looper.getMainLooper()))
            isActive = true
        }
    }.onSuccess { Log.i(TAG, "session on") }.onFailure { Log.w(TAG, "no session", it) }.getOrNull().also { session = it }

    private fun end() {
        val s = session ?: return
        session = null
        runCatching { s.isActive = false; s.release() }
        Log.i(TAG, "session off")
    }

    /** Logged, for the trial to show which of them Alexa uses. */
    private class Asked : PlayerService.Buttons() {
        override fun onPlay() { Log.i(TAG, "play"); super.onPlay() }
        override fun onPause() { Log.i(TAG, "pause"); super.onPause() }
        override fun onSkipToNext() { Log.i(TAG, "next"); super.onSkipToNext() }
        override fun onSeekTo(pos: Long) { Log.i(TAG, "seek to $pos ms"); super.onSeekTo(pos) }

        /** The remote's own keys go to the app's window. One it let through comes here too, and mustn't act a second time. */
        override fun onMediaButtonEvent(mediaButtonIntent: Intent): Boolean {
            @Suppress("DEPRECATION")
            val event = mediaButtonIntent.getParcelableExtra<KeyEvent>(Intent.EXTRA_KEY_EVENT)
            Log.i(TAG, "key ${event?.keyCode} seen=${event?.downTime == pressed}")
            if (event != null && event.downTime == pressed) return true
            return super.onMediaButtonEvent(mediaButtonIntent)
        }
    }
}
