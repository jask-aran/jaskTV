package app.opentv.shots

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.Shader
import android.graphics.Typeface
import android.net.Uri
import android.text.format.Formatter
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.opentv.account.ServerMediaLibrary
import app.opentv.ui.JaskChromeFrame
import app.opentv.ui.JaskDestination
import app.opentv.ui.JaskSurfaceHost
import app.opentv.ui.library.JaskLibraryContent
import app.opentv.ui.library.LibraryViewModel
import app.opentv.ui.vod.JaskEpisodeRow
import app.opentv.ui.vod.JaskSectionTitle
import app.opentv.ui.vod.JaskSeasonStrip
import app.opentv.ui.vod.JaskTheme
import app.opentv.ui.vod.SeasonSummary
import app.opentv.ui.vod.SourceMode
import app.opentv.ui.vod.SourceRow
import app.opentv.ui.vod.SourcesPanel
import app.opentv.ui.vod.SourcesSheet
import java.io.File
import kotlin.random.Random

internal enum class LibraryShotPosition { TOP, GRID, END }

@Composable
internal fun LibraryPrototype(position: LibraryShotPosition = LibraryShotPosition.TOP) {
    val context = LocalContext.current
    val fixture = remember(context) { LibraryFixture(FixtureArt(context.cacheDir)) }
    val grid = rememberLazyGridState()
    JaskTheme {
        JaskChromeFrame(JaskDestination.LIBRARY, {}, "", {}, {}, emptyList(), filterIcon = null) {
            if (position != LibraryShotPosition.TOP) LaunchedEffect(position) {
                // Let the shell place its initial focus before showing a section further down.
                kotlinx.coroutines.delay(200)
                val index = if (position == LibraryShotPosition.GRID) 3 else grid.layoutInfo.totalItemsCount - 1
                if (index >= 0) grid.scrollToItem(index)
            }
            JaskLibraryContent(
                query = "",
                activity = fixture.activity,
                watchlist = fixture.watchlist,
                serverFiles = fixture.files,
                onOpenActivity = {},
                onWatched = {},
                onRemove = {},
                onOpenMovie = {},
                onOpenSeries = {},
                onPlayUnidentified = {},
                onOpenClassic = {},
                gridState = grid,
            )
        }
    }
}

@Composable
internal fun LibraryShowPrototype() {
    val context = LocalContext.current
    val fixture = remember(context) { LibraryFixture(FixtureArt(context.cacheDir)) }
    val title = ServerMediaLibrary.titles(fixture.files, movie = false).first { it.title == "Atlanta" }
    val episodes = ServerMediaLibrary.episodes(requireNotNull(title.tmdbId), title.files)
    val seasons = episodes.groupBy { it.season }
    val summaries = seasons.map { (number, files) -> SeasonSummary(number, files.size, 0, null) }
    var selected by remember { mutableIntStateOf(summaries.first().season) }
    JaskTheme {
        Column(Modifier.fillMaxSize().background(Color(0xFF171717)).padding(top = 20.dp)) {
            Text(title.title, modifier = Modifier.padding(horizontal = 20.dp), style = MaterialTheme.typography.headlineMedium,
                fontWeight = FontWeight.Bold, color = Color.White)
            Box(Modifier.padding(start = 20.dp, top = 20.dp)) { JaskSectionTitle("Episodes in your library") }
            JaskSeasonStrip(summaries, selected, title.poster) { selected = it }
            Spacer(Modifier.height(8.dp))
            seasons[selected].orEmpty().forEach { episode ->
                val still = remember(episode.id) { fixture.art.landscape(episode.title) }
                JaskEpisodeRow(episode.copy(stillUrl = still), title.title, null, isNext = false, onPlay = {}) {}
            }
        }
    }
}

@Composable
internal fun LibrarySourcesPrototype() {
    val context = LocalContext.current
    val fixture = remember(context) { LibraryFixture(FixtureArt(context.cacheDir)) }
    val title = ServerMediaLibrary.titles(fixture.files, movie = true).first { it.title == "Arrival" }
    JaskTheme {
        JaskSurfaceHost(Modifier.fillMaxSize(), background = {
            coil.compose.AsyncImage(title.backdrop, null, contentScale = androidx.compose.ui.layout.ContentScale.Crop,
                modifier = Modifier.fillMaxSize())
        }) {
            SourcesSheet(title.title, title.year?.toString(), SourceMode.WATCH, null, {}) {
                SourcesPanel(
                    provider = listOf(SourceRow("English · HD", "Example playlist", play = { true })),
                    torrentRoute = "jaskTV server",
                    torrents = emptyList(),
                    mode = SourceMode.WATCH,
                    library = title.files.map { file ->
                        SourceRow(file.displayFilename, Formatter.formatShortFileSize(context, file.size),
                            recommended = "Recommended: stored on your home server", play = { true })
                    },
                )
            }
        }
    }
}

/** Provider and server samples share the same cards and data types the app uses. */
private class LibraryFixture(val art: FixtureArt) {
    private fun film(id: Long, title: String, year: Int, filename: String = "$title ($year).mkv") =
        ServerMediaLibrary.File(id = "film-$id", kind = "movie", tmdb = id, title = title, year = year,
            poster = art.poster(title), backdrop = art.landscape(title), guess_title = title, filename = filename,
            added = id, size = 12_600_000_000)

    private fun show(id: Long, title: String, year: Int, vararg episodes: Triple<Int, Int, String>) =
        episodes.map { (season, episode, name) ->
            ServerMediaLibrary.File(id = "show-$id-$season-$episode", kind = "episode", tmdb = id, title = title, year = year,
                poster = art.poster(title), backdrop = art.landscape(title), guess_title = title, added = id,
                season = season, episode = episode, episode_title = name, size = 1_220_000_000)
        }

    private val bear = show(30, "The Bear", 2022, Triple(2, 3, "Sundae"), Triple(2, 4, "Honeydew"))
    private val atlanta = show(105, "Atlanta", 2016, Triple(1, 1, "The Big Bang"), Triple(1, 3, "Go for Broke"),
        Triple(2, 1, "Alligator Man"))
    private val severance = show(107, "Severance", 2022, Triple(1, 1, "Good News About Hell"), Triple(1, 2, "Half Loop"),
        Triple(1, 3, "In Perpetuity"), Triple(2, 1, "Hello, Ms. Cobel"))
    private val pastLives = film(80, "Past Lives", 2023)
    private val arrival = film(108, "Arrival", 2016, "Arrival (2016) 2160p.mkv")
    private val lighthouse = film(106, "The Lighthouse", 2019)
    private val driveMyCar = film(104, "Drive My Car", 2021)
    private val moonlight = film(103, "Moonlight", 2016)
    private val portrait = film(102, "Portrait of a Lady on Fire", 2019)
    private val bladeRunner = film(101, "Blade Runner 2049", 2017)
    private val perfectDays = film(109, "Perfect Days", 2023)
    val files = listOf(arrival, lighthouse, driveMyCar, moonlight, portrait, bladeRunner) + atlanta + severance + listOf(
        ServerMediaLibrary.File(id = "unknown-film", filename = "Night Train (restored).mkv", guess_title = "Night Train",
            size = 4_800_000_000),
        ServerMediaLibrary.File(id = "unknown-episode", kind = "episode", filename = "Harbour Patrol - S02E04 - Storm Warning.mp4",
            guess_title = "Harbour Patrol", season = 2, episode = 4, size = 824_000_000),
    )

    val watchlist = (listOf(pastLives, perfectDays, arrival, moonlight, portrait, driveMyCar, lighthouse, bladeRunner) + bear + severance).let { entries ->
        (ServerMediaLibrary.titles(entries, movie = true) + ServerMediaLibrary.titles(entries, movie = false)).map { title ->
            LibraryViewModel.WatchItem(
                key = (if (title.isMovie) "m:" else "s:") + title.key,
                movie = title.takeIf { it.isMovie }?.let(ServerMediaLibrary::movie),
                series = title.takeUnless { it.isMovie }?.let(ServerMediaLibrary::series),
                title = title.title, poster = title.poster, year = title.year,
                rating = null, language = null, overview = null, chips = emptyList(),
            )
        }
    }

    private fun resume(file: ServerMediaLibrary.File, progress: Float, minutesLeft: Int?, position: Int, upNext: Boolean = false) =
        LibraryViewModel.Activity(
            mediaKey = file.id, title = file.displayTitle,
            episodeCode = file.season?.let { "S$it E${file.episode}" }, episodeName = file.episode_title, chips = emptyList(),
            seasonProgress = null, wideArt = file.backdrop, poster = file.poster, progress = progress, remainingMinutes = minutesLeft,
            upNext = upNext, newEpisode = false, durationMillis = 3_600_000, movieId = position.toLong().takeIf { file.isMovie },
            seriesRowId = position.toLong().takeIf { file.isEpisode }, updatedAt = 10L - position,
        )

    val activity = LibraryViewModel.LibraryActivity(continueWatching = listOf(
        resume(bear.first(), .60f, 18, 1), resume(pastLives, .42f, 53, 2), resume(atlanta[1], 0f, null, 3, upNext = true),
        resume(arrival, .68f, 38, 4), resume(severance[1], .28f, 37, 5), resume(lighthouse, .35f, 71, 6),
    ))
}

/** Local poster and landscape art. The title seeds the palette and shapes, so the same card looks the same in every render. */
internal class FixtureArt(cache: File) {
    private val directory = File(cache, "library-fixture-art").apply { mkdirs() }
    private val palettes = listOf(
        intArrayOf(0xff142133.toInt(), 0xff356a8d.toInt(), 0xffdbc395.toInt()),
        intArrayOf(0xff181f28.toInt(), 0xff567d6d.toInt(), 0xffcfd3a5.toInt()),
        intArrayOf(0xff2b1626.toInt(), 0xff8c474f.toInt(), 0xfff1a975.toInt()),
        intArrayOf(0xff1b2638.toInt(), 0xff415887.toInt(), 0xffe5a089.toInt()),
        intArrayOf(0xff292324.toInt(), 0xff795d45.toInt(), 0xffdac79a.toInt()),
        intArrayOf(0xff151d23.toInt(), 0xff387379.toInt(), 0xffb7d6c6.toInt()),
    )

    fun poster(title: String) = render(title, landscape = false)
    fun landscape(title: String) = render(title, landscape = true)

    private fun render(title: String, landscape: Boolean): String {
        val seed = title.hashCode()
        val file = File(directory, "$seed-$landscape.jpg")
        if (file.exists()) return Uri.fromFile(file).toString()
        val width = if (landscape) 480 else 320
        val height = if (landscape) 270 else 480
        val palette = palettes[Math.floorMod(seed, palettes.size)]
        val random = Random(seed)
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        paint.shader = LinearGradient(0f, 0f, width.toFloat(), height.toFloat(),
            intArrayOf(palette[0], palette[1], palette[0]), floatArrayOf(0f, .59f, 1f), Shader.TileMode.CLAMP)
        canvas.drawPaint(paint)

        val sunX = width * (.28f + random.nextFloat() * .44f)
        val sunY = height * (.28f + random.nextFloat() * .10f)
        val radius = width * (.13f + random.nextFloat() * .14f)
        paint.shader = RadialGradient(sunX, sunY, radius * 1.7f, palette[2] and 0xbfffffff.toInt(), palette[2] and 0x00ffffff, Shader.TileMode.CLAMP)
        canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), paint)
        paint.shader = null
        paint.color = palette[2]
        canvas.drawCircle(sunX, sunY, radius * .36f, paint)

        // Uneven horizons in three layers give the fixture stills some depth without photos.
        repeat(3) { layer ->
            val ridge = Path()
            val base = height * (.52f + layer * .12f)
            ridge.moveTo(0f, height.toFloat())
            for (point in 0..9) {
                val x = width * point / 9f
                val y = base + random.nextFloat() * height * .17f
                ridge.lineTo(x, y)
            }
            ridge.lineTo(width.toFloat(), height.toFloat())
            ridge.close()
            paint.color = if (layer == 0) palette[1] else palette[0]
            paint.alpha = 165 + layer * 45
            canvas.drawPath(ridge, paint)
        }

        if (!landscape) {
            paint.color = 0xfff3eee4.toInt()
            paint.typeface = Typeface.create("serif", Typeface.BOLD)
            paint.textAlign = Paint.Align.CENTER
            paint.textSize = 33f
            paint.setShadowLayer(5f, 0f, 2f, android.graphics.Color.BLACK)
            val lines = mutableListOf<String>()
            for (word in title.split(' ')) {
                val candidate = if (lines.isEmpty()) word else "${lines.last()} $word"
                if (lines.isEmpty() || paint.measureText(candidate) > width - 32) lines.add(word)
                else lines[lines.lastIndex] = candidate
            }
            lines.forEachIndexed { index, line ->
                canvas.drawText(line, width / 2f, height * .77f + (index - (lines.size - 1) / 2f) * 37f, paint)
            }
        }
        file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.JPEG, 90, it) }
        bitmap.recycle()
        return Uri.fromFile(file).toString()
    }
}
