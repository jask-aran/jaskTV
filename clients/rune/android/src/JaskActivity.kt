package app.jasktv.rune

import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import dev.rune.RuneActivity
import java.lang.ref.WeakReference

/**
 * Rune's host activity with jaskTV's rotation rules, as the old app had them: a phone browses upright and turns on
 * its side to play, a tablet turns freely, and a TV is left alone. The native side calls [setPlaying].
 */
class JaskActivity : RuneActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        current = WeakReference(this)
        applyOrientation()
    }

    override fun onDestroy() {
        if (current.get() === this) current = WeakReference<JaskActivity>(null)
        super.onDestroy()
    }

    private fun applyOrientation() {
        val config = resources.configuration
        if ((config.uiMode and Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_TELEVISION) return
        if (isInMultiWindowMode) return
        requestedOrientation = when {
            playing -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            config.smallestScreenWidthDp >= 600 -> ActivityInfo.SCREEN_ORIENTATION_FULL_USER
            else -> ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT
        }
    }

    companion object {
        private var current = WeakReference<JaskActivity>(null)
        @Volatile private var playing = false

        @JvmStatic
        fun setPlaying(on: Boolean) {
            playing = on
            Handler(Looper.getMainLooper()).post { current.get()?.applyOrientation() }
        }
    }
}
