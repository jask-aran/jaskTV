package app.opentv.screenshots

import androidx.compose.foundation.background
import androidx.compose.material.icons.filled.Star
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.unit.dp
import app.opentv.ui.JaskDestination
import app.opentv.ui.LayoutClass
import app.opentv.ui.LocalJaskContentPadding
import app.opentv.ui.LocalLayoutClass
import app.opentv.ui.VodViewModel.CatalogueHome
import app.opentv.ui.VodViewModel.HomeSection
import app.opentv.ui.VodViewModel.HomeStyle
import app.opentv.ui.VodViewModel.HomeTitle
import app.opentv.ui.channels.MyTvPrototype
import app.opentv.ui.JaskChromeFrame
import app.opentv.ui.library.JaskLibraryContent
import app.opentv.ui.library.LibraryViewModel
import app.opentv.ui.vod.HeroFacts
import app.opentv.ui.vod.JaskActionTile
import app.opentv.ui.vod.JaskCredits
import app.opentv.ui.vod.JaskHero
import app.opentv.ui.vod.JaskPlayPill
import app.opentv.ui.vod.JaskPosterCard
import app.opentv.ui.vod.JaskTheme
import app.opentv.ui.vod.PosterFacts
import app.opentv.ui.vod.jaskHome
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * Renders TV screens to PNG on the JVM, with fixture data and no network, emulator or device.
 * Output: PNGs in app/build/outputs/roborazzi/. Run: tools/shots.sh (see AGENTS.md, "UI preview loop").
 * This is a look-at-it harness, not a test suite: it records images and asserts nothing.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
// 960 x 540 dp at 2x: a 1080p TV, which is what the Fire TV renders the UI at.
// SDK 32: the animated AGSL page background needs API 33 and the JVM renderer cannot compile it, so the app's own flat-page fallback draws instead.
@Config(sdk = [32], qualifiers = "w960dp-h540dp-television-xhdpi", application = android.app.Application::class)
class TvScreenshotTest {
    @get:Rule val rule = createComposeRule()

    private fun shoot(name: String, content: @Composable () -> Unit) {
        rule.setContent {
            CompositionLocalProvider(LocalLayoutClass provides LayoutClass.TV) { JaskTheme { Box(Modifier.fillMaxSize().background(androidx.compose.ui.graphics.Color(0xFF141312))) { content() } } }
        }
        rule.mainClock.advanceTimeBy(500)
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    }

    @Test fun moviesHome() = shoot("tv-movies-home") {
        JaskChromeFrame(JaskDestination.MOVIES, {}, "", {}, {}, emptyList()) {
            LazyVerticalGrid(GridCells.Fixed(6), Modifier.fillMaxSize(), contentPadding = LocalJaskContentPadding.current) {
                jaskHome(FixtureHome, columns = 6, watchlist = null, onOpen = {})
            }
        }
    }

    @Test fun library() = shoot("tv-library") {
        JaskChromeFrame(JaskDestination.LIBRARY, {}, "", {}, {}, emptyList()) {
            JaskLibraryContent("", FixtureActivity, FixtureWatchlist, {}, {}, {}, {}, downloadsPage = {}, classicPage = {})
        }
    }

    @Test fun titlePage() = shoot("tv-title-page") {
        androidx.compose.foundation.lazy.LazyColumn(Modifier.fillMaxSize()) {
            item {
                JaskHero("Inception", null, null,
                    HeroFacts(rank = 1, rating = 8.4, quality = "4K", text = listOf("2010", "2h 28m", "Sci-Fi"), scores = listOf("IMDb" to "8.8", "RT" to "87%")),
                    androidx.compose.ui.graphics.Color(0xFF141312), onBack = {}, blurb = FixtureTitles[0].overview) {
                    JaskPlayPill("Play", progress = 0.4f) {}
                    JaskActionTile(androidx.compose.material.icons.Icons.Filled.Star, "Watchlist") {}
                }
            }
            item { JaskCredits("Action, Sci-Fi", "Leonardo DiCaprio, Elliot Page, Tom Hardy", "Christopher Nolan") }
        }
    }

    @Test fun myTvGuide() = shoot("tv-my-tv-guide") { MyTvPrototype(width = 960) }

    @Test fun posterCards() = shoot("tv-poster-cards") {
        Box(Modifier.fillMaxSize().padding(24.dp)) {
            androidx.compose.foundation.layout.Row(horizontalArrangement = androidx.compose.foundation.layout.Arrangement.spacedBy(14.dp)) {
                FixtureTitles.take(4).forEach { t ->
                    Box(Modifier.width(158.dp)) { JaskPosterCard(t.title, null, PosterFacts(rank = t.rank, rating = t.rating), {}) }
                }
            }
        }
    }
}

private fun title(i: Int, name: String, year: Int, rating: Double, rank: Int? = null) =
    HomeTitle(key = "t$i", title = name, poster = null, backdrop = null, year = year, rating = rating, language = "en",
        overview = "A fixture synopsis for $name, long enough to wrap onto a second line in the hero banner.", rank = rank)

internal val FixtureTitles = listOf(
    title(1, "Inception", 2010, 8.4, 1), title(2, "The Dark Knight", 2008, 8.5, 2), title(3, "Dune: Part Two", 2024, 8.2, 3),
    title(4, "Arrival", 2016, 7.9, 4), title(5, "Blade Runner 2049", 2017, 7.6, 5), title(6, "Interstellar", 2014, 8.4, 6),
    title(7, "Mad Max: Fury Road", 2015, 7.6), title(8, "Whiplash", 2014, 8.4),
)

internal val FixtureHome = CatalogueHome(
    featured = FixtureTitles.take(3),
    sections = listOf(
        HomeSection("trending", "Trending this week", HomeStyle.POSTERS, FixtureTitles),
        HomeSection("popular", "Popular on your sources", HomeStyle.POSTERS, FixtureTitles.reversed()),
        HomeSection("wide", "Top rated", HomeStyle.WIDE, FixtureTitles.take(5)),
    ),
)

private fun activity(i: Int, name: String, code: String?, progress: Float, left: Int, new: Boolean = false) = LibraryViewModel.Activity(
    mediaKey = "a$i", title = name, episodeCode = code, episodeName = code?.let { "Episode name $i" }, chips = listOf("2024", "EN"),
    seasonProgress = code?.let { "Ep $i of 10" }, wideArt = null, poster = null, progress = progress, remainingMinutes = left, upNext = false,
    newEpisode = new, durationMillis = 3_000_000, movieId = if (code == null) i.toLong() else null, seriesRowId = if (code != null) i.toLong() else null,
    updatedAt = 1_800_000_000_000L - i * 3_600_000L)

internal val FixtureActivity = LibraryViewModel.LibraryActivity(
    continueWatching = listOf(activity(1, "Severance", "S2 · E4", 0.45f, 28, new = true), activity(2, "Dune: Part Two", null, 0.7f, 41),
        activity(3, "The Bear", "S3 · E1", 0.1f, 50), activity(4, "Arrival", null, 0.3f, 80)),
    watched = listOf(activity(5, "Whiplash", null, 1f, 0)),
)

internal val FixtureWatchlist = FixtureTitles.take(5).map {
    LibraryViewModel.WatchItem(key = it.key, movie = null, series = null, title = it.title, poster = null, year = it.year, rating = it.rating,
        language = "en", overview = it.overview, chips = listOf("${it.year}", "EN"))
}
