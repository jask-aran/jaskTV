package app.opentv.desktop

import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.ImageComposeScene
import androidx.compose.ui.unit.Density
import androidx.compose.ui.use
import org.jetbrains.skia.EncodedImageFormat
import java.io.File
import kotlin.system.exitProcess

/**
 * Screen renders without a window (`:desktop:shots`, run by `tools/shots.sh desktop`): draws each
 * desktop screen, with the real data in JASKTV_HOME, to <dir>/desktop-<screen>.png. Not a test.
 * Args: output dir, optional comma-separated name filter.
 */
fun main(args: Array<String>) {
    val dir = File(args.getOrNull(0) ?: "build/shots").apply { mkdirs() }
    val only = args.getOrNull(1).orEmpty().split(',').map { it.trim() }.filter { it.isNotEmpty() }
    val screens = (listOf(Destination.MOVIES, Destination.SHOWS, Destination.LIBRARY).map { Triple("desktop-" + it.name.lowercase(), it, app.opentv.ui.SharedHave.ALL) } +
        listOf(Destination.MOVIES, Destination.SHOWS).map { Triple("desktop-" + it.name.lowercase() + "-server", it, app.opentv.ui.SharedHave.SERVER) })
        .filter { (name, _, _) -> only.isEmpty() || only.any { it in name } }
    for ((name, destination, have) in screens) {
        // The main window's default size (Main.kt), at 1x.
        ImageComposeScene(1440, 900, Density(1f)) { JaskDesktopApp(onPlay = { }, start = destination, startHave = have) }.use { scene ->
            // Catalogue loads and artwork arrive asynchronously: keep drawing frames until they have landed.
            val start = System.nanoTime()
            var image = scene.render(0)
            while (System.nanoTime() - start < 8_000_000_000L) {
                Thread.sleep(100)
                Snapshot.sendApplyNotifications()
                image = scene.render(System.nanoTime() - start)
            }
            File(dir, "$name.png").writeBytes(image.encodeToData(EncodedImageFormat.PNG)!!.bytes)
            println("shot $name ${image.width}x${image.height}")
        }
    }
    if (only.isEmpty() || only.any { it in "desktop-show" }) {
        val show = ServerMedia.titles().map { it.first }.firstOrNull { it.isShow && it.title.startsWith("Violet") }
        ImageComposeScene(1440, 900, Density(1f)) { JaskDesktopApp(onPlay = { }, start = Destination.LIBRARY, startOpen = show) }.use { scene ->
            var image = scene.render(0)
            repeat(50) { Thread.sleep(100); Snapshot.sendApplyNotifications(); image = scene.render(it * 100_000_000L) }
            File(dir, "desktop-show.png").writeBytes(image.encodeToData(EncodedImageFormat.PNG)!!.bytes)
            println("shot desktop-show")
        }
    }
    if (only.isEmpty() || only.any { it in "desktop-title" }) {
        // A catalogue film's title page (TMDB details: logo, facts, cast, More like this), drawn tall to show the sections.
        val film = kotlinx.coroutines.runBlocking { DesktopCatalogue.movies() }.featured.firstOrNull()
        ImageComposeScene(1440, 1800, Density(1f)) { JaskDesktopApp(onPlay = { }, start = Destination.MOVIES, startOpen = film) }.use { scene ->
            var image = scene.render(0)
            repeat(60) { Thread.sleep(100); Snapshot.sendApplyNotifications(); image = scene.render(it * 100_000_000L) }
            File(dir, "desktop-title.png").writeBytes(image.encodeToData(EncodedImageFormat.PNG)!!.bytes)
            println("shot desktop-title")
        }
    }
    if (only.isEmpty() || only.any { it in "desktop-player" }) {
        // The player with its controls showing; the video itself may be missing where libmpv isn't loaded.
        PinControls = true
        val own = ServerMedia.titles().firstOrNull { it.first.isShow }?.first
        val file = own?.files?.getOrNull(2)
        ImageComposeScene(1440, 900, Density(1f)) {
            Player(Playing(file?.url ?: "http://127.0.0.1:7000/none", file?.let { "${it.label} · ${it.name}" } ?: "", null, subtitle = own?.title,
                next = own?.files.orEmpty().drop(3).take(2).map { Playing(it.url, "${it.label} · ${it.name}", null) }), fullscreen = false, onFullscreen = {}, onClose = {})
        }.use { scene ->
            var image = scene.render(0)
            repeat(40) { Thread.sleep(100); Snapshot.sendApplyNotifications(); image = scene.render(it * 100_000_000L) }
            File(dir, "desktop-player.png").writeBytes(image.encodeToData(EncodedImageFormat.PNG)!!.bytes)
            println("shot desktop-player")
        }
    }
    if (only.isEmpty() || only.any { it in "desktop-player-intro" }) {
        // Five seconds into an episode's intro, controls hidden: the Skip intro pill on its own.
        PinControls = false; ShotPanel = "NONE"
        val own = ServerMedia.titles().map { it.first }.firstOrNull { t -> t.isShow && t.files.any { it.intro != null } }
        val file = own?.files?.firstOrNull { it.intro != null }
        ShotSeek = file?.intro?.start?.plus(5)
        ImageComposeScene(1440, 900, Density(1f)) {
            Player(Playing(file?.url ?: "http://127.0.0.1:7000/none", file?.let { "${it.label} · ${it.name}" } ?: "", null, subtitle = own?.title,
                intro = file?.intro, credits = file?.credits), fullscreen = false, onFullscreen = {}, onClose = {})
        }.use { scene ->
            var image = scene.render(0)
            repeat(60) { Thread.sleep(100); Snapshot.sendApplyNotifications(); image = scene.render(it * 100_000_000L) }
            File(dir, "desktop-player-intro.png").writeBytes(image.encodeToData(EncodedImageFormat.PNG)!!.bytes)
            println("shot desktop-player-intro ${own?.title} ${file?.label} ${file?.intro}")
        }
        ShotSeek = null
    }
    if (only.isEmpty() || only.any { it in "desktop-player-tracks" }) {
        // The player with its controls showing; the video itself may be missing where libmpv isn't loaded.
        PinControls = true; ShotPanel = "TRACKS"
        val own = ServerMedia.titles().firstOrNull { it.first.isShow }?.first
        val file = own?.files?.getOrNull(2)
        ImageComposeScene(1440, 900, Density(1f)) {
            Player(Playing(file?.url ?: "http://127.0.0.1:7000/none", file?.let { "${it.label} · ${it.name}" } ?: "", null, subtitle = own?.title,
                next = own?.files.orEmpty().drop(3).take(2).map { Playing(it.url, "${it.label} · ${it.name}", null) }), fullscreen = false, onFullscreen = {}, onClose = {})
        }.use { scene ->
            var image = scene.render(0)
            repeat(40) { Thread.sleep(100); Snapshot.sendApplyNotifications(); image = scene.render(it * 100_000_000L) }
            File(dir, "desktop-player-tracks.png").writeBytes(image.encodeToData(EncodedImageFormat.PNG)!!.bytes)
            println("shot desktop-player-tracks")
        }
    }
    exitProcess(0)
}
