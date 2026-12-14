package app.opentv.shots

import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Handler
import android.os.Looper
import android.view.PixelCopy
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.weight
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.opentv.ui.LayoutClass
import app.opentv.ui.LocalLayoutClass
import app.opentv.account.ServerMediaLibrary
import app.opentv.ui.library.LibraryType
import app.opentv.ui.library.TypeSwitch
import app.opentv.ui.vod.JaskPosterCard
import app.opentv.ui.vod.PosterFacts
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
        val wall = System.nanoTime() + 3_000_000_000L
        var simulatedMs = 0
        while (System.nanoTime() < wall && simulatedMs < 600) {
            if (looper.isIdle) { ShadowSystemClock.advanceBy(Duration.ofMillis(16)); simulatedMs += 16 } else looper.runOneTask()
        }
        val view = activity.window.decorView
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

/** Fixture-only Library tab, so phone and TV poster density can be reviewed without account or server data. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun LibraryPrototype() {
    val phone = LocalLayoutClass.current == LayoutClass.PHONE
    val titles = listOf(
        ServerMediaLibrary.Title("movie:1", true, 1, "The Lighthouse", 2019, null, null, null, 3, emptyList()),
        ServerMediaLibrary.Title("movie:2", true, 2, "Arrival", 2016, null, null, null, 2, emptyList()),
        ServerMediaLibrary.Title("movie:3", true, 3, "Drive My Car", 2021, null, null, null, 1, emptyList()),
        ServerMediaLibrary.Title("show:1", false, 1, "Atlanta", 2016, null, null, null, 4, emptyList()),
        ServerMediaLibrary.Title("show:2", false, 2, "House of the Dragon", 2022, null, null, null, 0, emptyList()),
    )
    val unidentified = listOf(
        ServerMediaLibrary.File("shot-1", kind = "movie", guess_title = "A Man Called Otto (2022)"),
        ServerMediaLibrary.File("shot-2", kind = "episode", guess_title = "Atlanta S01E01"),
    )
    Column(Modifier.fillMaxSize().background(Color(0xFF141312)).padding(horizontal = 20.dp, vertical = 14.dp)) {
        Text("Continue watching", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold, color = Color.White)
        Row(Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            listOf("The Bear · S2 E3", "Past Lives · 42%", "Atlanta · S1 E6").take(if (phone) 1 else 3).forEach { label ->
                Text(label, color = Color(0xFFE4E4E4), style = MaterialTheme.typography.labelLarge,
                    modifier = Modifier.weight(1f).background(Color(0xFF242220)).padding(12.dp))
            }
        }
        Spacer(Modifier.height(18.dp))
        Text("Watchlist", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold, color = Color.White)
        Text("Movies and shows you saved", color = Color(0xFFAAAAAA), style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(top = 5.dp))
        Spacer(Modifier.height(18.dp))
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Your library · ${titles.size}", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold, color = Color.White)
            TypeSwitch(LibraryType.ALL) {}
        }
        Spacer(Modifier.height(10.dp))
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(10.dp),
            maxItemsInEachRow = if (phone) 3 else 6) {
            titles.forEach { item ->
                Box(Modifier.weight(1f)) {
                    JaskPosterCard(item.title, null, PosterFacts(extra = listOf("Yours"))) {}
                }
            }
        }
        Spacer(Modifier.height(12.dp))
        Text("Not identified · ${unidentified.size}", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold, color = Color(0xFFF4F4F4))
        Spacer(Modifier.height(10.dp))
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(10.dp),
            maxItemsInEachRow = if (phone) 3 else 6) {
            unidentified.forEach { file ->
                Box(Modifier.weight(1f)) {
                    JaskPosterCard(file.displayTitle, file.poster, PosterFacts(extra = listOf("Yours", "Not identified"))) {}
                }
            }
        }
    }
}

class Shot(val name: String, val device: Device, val content: @Composable () -> Unit) {
    override fun toString() = name
}
