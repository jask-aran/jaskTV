package app.jasktv.rune

import android.app.PictureInPictureParams
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Rational
import android.view.Display
import dev.rune.RuneActivity
import java.lang.ref.WeakReference
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.abs
import kotlin.math.round

/** Pauses the player (in libjasktv_rune.so) when the app stops. */
private external fun nativeStopped()

/**
 * Rune's host activity with what the old app did around the player: a phone browses upright and turns on its side
 * to play, a tablet turns freely and a TV is left alone; a phone or tablet leaving the player goes to picture in
 * picture; a TV can switch its refresh rate to suit the video. The native side calls [setPlaying] and
 * [matchFrameRate].
 */
class JaskActivity : RuneActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        current = WeakReference(this)
        applyPlaying()
    }

    override fun onDestroy() {
        if (current.get() === this) current = WeakReference<JaskActivity>(null)
        super.onDestroy()
    }

    private fun isTv(): Boolean =
        (resources.configuration.uiMode and Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_TELEVISION

    private fun pipSupported(): Boolean =
        !isTv() && packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    private fun pipParams(): PictureInPictureParams {
        val b = PictureInPictureParams.Builder().setAspectRatio(Rational(16, 9))
        if (Build.VERSION.SDK_INT >= 31) b.setAutoEnterEnabled(playing).setSeamlessResizeEnabled(true)
        return b.build()
    }

    private fun applyPlaying() {
        if (pipSupported()) runCatching { setPictureInPictureParams(pipParams()) }
        if (!playing) preferMode(0)
        if (isTv() || isInMultiWindowMode) return
        requestedOrientation = when {
            playing -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            resources.configuration.smallestScreenWidthDp >= 600 -> ActivityInfo.SCREEN_ORIENTATION_FULL_USER
            else -> ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT
        }
    }

    // Android 12 and later enter picture in picture by themselves (setAutoEnterEnabled); older ones do it here.
    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (playing && Build.VERSION.SDK_INT < 31 && pipSupported()) runCatching { enterPictureInPictureMode(pipParams()) }
    }

    // Rune stops drawing when the activity pauses, but a picture-in-picture window is still on screen.
    override fun onPictureInPictureModeChanged(isInPictureInPictureMode: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        if (isInPictureInPictureMode) runeView.onResume()
    }

    override fun onPause() {
        super.onPause()
        if (isInPictureInPictureMode) runeView.onResume()
    }

    override fun onStop() {
        if (!isChangingConfigurations) runCatching { nativeStopped() }
        super.onStop()
    }

    @Suppress("DEPRECATION")
    private fun display(): Display? =
        if (Build.VERSION.SDK_INT >= 30) runCatching { display }.getOrNull() else windowManager.defaultDisplay

    private fun preferMode(id: Int) {
        val lp = window.attributes
        if (lp.preferredDisplayModeId == id) return
        lp.preferredDisplayModeId = id
        window.attributes = lp
    }

    /** Same resolution, a refresh rate that is a whole multiple of [fps], the highest such; null if none or already. */
    private fun pickMode(fps: Float): Int? {
        val d = display() ?: return null
        val now = d.mode
        fun multiple(refresh: Float): Boolean {
            val k = round(refresh / fps)
            return k >= 1 && abs(refresh - k * fps) / refresh < 0.001f
        }
        if (multiple(now.refreshRate)) return null
        return d.supportedModes
            .filter { it.physicalWidth == now.physicalWidth && it.physicalHeight == now.physicalHeight && multiple(it.refreshRate) }
            .maxByOrNull { it.refreshRate }?.modeId
    }

    companion object {
        private var current = WeakReference<JaskActivity>(null)
        @Volatile private var playing = false
        private val main = Handler(Looper.getMainLooper())

        @JvmStatic
        fun setPlaying(on: Boolean) {
            playing = on
            main.post { current.get()?.applyPlaying() }
        }

        /** On a TV, asks for a display mode to suit [fps]. True when the display is switching. */
        @JvmStatic
        fun matchFrameRate(fps: Float): Boolean {
            var switching = false
            val done = CountDownLatch(1)
            main.post {
                try {
                    val a = current.get()
                    if (a != null && a.isTv() && fps > 0f) {
                        val id = a.pickMode(fps)
                        if (id != null) { a.preferMode(id); switching = true }
                    }
                } finally { done.countDown() }
            }
            done.await(2, TimeUnit.SECONDS)
            return switching
        }
    }
}
