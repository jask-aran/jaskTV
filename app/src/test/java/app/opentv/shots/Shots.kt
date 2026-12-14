package app.opentv.shots

import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.KeyEvent
import android.view.PixelCopy
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import app.opentv.ui.LayoutClass
import app.opentv.ui.LocalLayoutClass
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.Robolectric
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock
import java.io.File
import java.time.Duration

/**
 * Screen renders: draws each [Shot] to app/build/shots/<name>.png on the JVM, with no device.
 * Not a test suite (the repo has none by choice): nothing is compared or asserted. Run with
 * `tools/shots.sh [name-filter,…]`. Add a screen by adding a fixture composable (no ViewModel,
 * no network, like MyTvPrototype) to [ShotList].
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class) // not OpenTvApp: no sync, workers or database
class Shots(private val shot: Shot) {
    companion object {
        @JvmStatic
        @ParameterizedRobolectricTestRunner.Parameters(name = "{0}")
        fun shots(): List<Array<Any>> {
            val only = System.getProperty("shots.only").orEmpty().split(',').map { it.trim() }.filter { it.isNotEmpty() }
            return ShotList.all.filter { s -> only.isEmpty() || only.any { it in s.name } }.map { arrayOf(it) }
        }
    }

    @Test
    fun render() {
        RuntimeEnvironment.setQualifiers(shot.device.qualifiers)
        val activity = Robolectric.buildActivity(ComponentActivity::class.java).setup().get()
        activity.setContent { CompositionLocalProvider(LocalLayoutClass provides shot.device.layout) { shot.content() } }
        val looper = shadowOf(Looper.getMainLooper())
        // Settle: run what is due, step the clock a frame at a time, for ~0.6 s of app time. Capped by wall
        // time too, because a screen that keeps posting work (tickers, endless animations) never goes idle.
        fun settle(frameMs: Int) {
            val wall = System.nanoTime() + 3_000_000_000L
            var simulatedMs = 0
            while (System.nanoTime() < wall && simulatedMs < frameMs) {
                if (looper.isIdle) { ShadowSystemClock.advanceBy(Duration.ofMillis(16)); simulatedMs += 16 } else looper.runOneTask()
            }
        }
        settle(600)
        val view = activity.window.decorView
        if (shot.keys.isNotEmpty()) view.dispatchWindowFocusChanged(true)
        for (code in shot.keys) {
            if (code == KeyEvent.KEYCODE_BACK) activity.onBackPressedDispatcher.onBackPressed()
            else {
                val now = SystemClock.uptimeMillis()
                activity.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0))
                activity.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, code, 0))
            }
            settle(220)
        }
        val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
        var copied = false
        runCatching {
            var done = false
            PixelCopy.request(activity.window, bitmap, { copied = it == PixelCopy.SUCCESS; done = true }, Handler(Looper.getMainLooper()))
            val until = System.nanoTime() + 3_000_000_000L
            while (!done && System.nanoTime() < until) looper.runOneTask() // not idle(): busy screens never go idle
        }
        // Software fallback: misses blur and other render effects, but shows layout.
        if (!copied) view.draw(Canvas(bitmap))
        val dir = File(System.getProperty("shots.dir") ?: "build/shots").apply { mkdirs() }
        File(dir, "${shot.name}.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        println("shot ${shot.name} ${bitmap.width}x${bitmap.height}${if (copied) "" else " (software)"}")
    }
}

/** Screen sizes in dp, matching the real devices. */
enum class Device(val qualifiers: String, val layout: LayoutClass) {
    TV("w960dp-h540dp-land-television-xhdpi", LayoutClass.TV),           // Fire TV: 1920x1080 UI at 320 dpi
    PHONE("w384dp-h832dp-port-xxhdpi", LayoutClass.PHONE),               // Galaxy S25 Ultra: 1440x3120 at 3.75
    TABLET("w1280dp-h800dp-land-hdpi", LayoutClass.TABLET),
}

class Shot(val name: String, val device: Device, val keys: List<Int> = emptyList(), val content: @Composable () -> Unit) {
    override fun toString() = name
}
