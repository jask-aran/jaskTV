/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.ChevronLeft
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.loadXmlImageVector
import androidx.compose.ui.res.useResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.input.key.*
import app.opentv.ui.SharedMediaCard
import app.opentv.catalogue.tmdbHint
import app.opentv.ui.homeBleed
import app.opentv.ui.SharedBrowse
import app.opentv.ui.SharedBrowseBar
import app.opentv.ui.SharedBrowseEmpty
import app.opentv.ui.SharedHave
import app.opentv.ui.SharedSortable
import app.opentv.ui.SharedChip
import app.opentv.ui.SharedSort
import app.opentv.ui.SharedSortMenu
import app.opentv.ui.SharedGenreMenu
import app.opentv.ui.sortedFor
import app.opentv.ui.SharedMediaHome
import app.opentv.ui.SharedMediaHomeScreen
import app.opentv.ui.LayoutClass
import app.opentv.ui.LocalLayoutClass
import app.opentv.ui.SharedMediaShelf
import app.opentv.ui.SharedMediaShelfStyle
import app.opentv.ui.SharedMediaPosterCard
import app.opentv.ui.SharedMediaWideCard
import coil3.compose.AsyncImage
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.xml.sax.InputSource
import java.util.Locale

private val Canvas = Color(0xFF0B0B0C)
private val Ink = Color(0xFFF4F1ED)
private val Dim = Color(0xFFA9A49F)

enum class Destination(val label: String, val icon: ImageVector) {
    MOVIES("Movies", Icons.Outlined.Movie), SHOWS("Shows", Icons.Outlined.Tv),
    LIVE("Live TV", Icons.Outlined.LiveTv), LIBRARY("Library", Icons.Outlined.CollectionsBookmark),
}

/** The jaskTV desktop app: glass sidebar, ambient waves background, Movies/Shows homes, search and media pages. */
@Composable
fun JaskDesktopApp(onPlay: (Playing) -> Unit, start: Destination = Destination.MOVIES, startHave: SharedHave = SharedHave.ALL,
    startOpen: Title? = null) {
    var destination by remember { mutableStateOf(start) }
    var query by remember { mutableStateOf("") }
    var open by remember { mutableStateOf(startOpen) }
    // Both homes and your server's titles load at start, so the first switch to either doesn't wait.
    LaunchedEffect(Unit) {
        launch { HomeCache.refreshOwned() }
        launch { HomeCache.refresh("movies") }
        launch { HomeCache.refresh("shows") }
    }
    // Keep watching, in the sidebar: re-read whenever the player closes or your server's titles arrive.
    LaunchedEffect(PlaybackEnded.count, HomeCache.owned) {
        runCatching { continueWatching(HomeCache.owned.orEmpty().map { it.first }) }.onSuccess { HomeCache.watching = it }
    }
    val watching = HomeCache.watching
    var art by remember { mutableStateOf<String?>(null) }
    val searchFocus = remember { androidx.compose.ui.focus.FocusRequester() }
    var searchRequest by remember { mutableStateOf(0) }
    fun select(d: Destination) { destination = d; open = null; query = "" }
    CompositionLocalProvider(LocalLayoutClass provides LayoutClass.TABLET) {
    MaterialTheme(colorScheme = darkColorScheme(background = Canvas, surface = Color(0xFF1B1A19), primary = Ink, onPrimary = Canvas)) {
        // Keys that work anywhere: Ctrl+1–4 tabs, Ctrl+F search, Esc back from a title.
        Box(Modifier.fillMaxSize().background(Canvas).onPreviewKeyEvent { k ->
            if (k.type != androidx.compose.ui.input.key.KeyEventType.KeyDown) return@onPreviewKeyEvent false
            val digit = listOf(Key.One, Key.Two, Key.Three, Key.Four).indexOf(k.key)
            when {
                k.isCtrlPressed && digit >= 0 -> { select(Destination.entries[digit]); true }
                k.isCtrlPressed && k.key == Key.F -> { searchRequest++; true }
                k.key == Key.Escape && open != null -> { open = null; true }
                k.isAltPressed && k.key == Key.DirectionLeft && open != null -> { open = null; true }
                else -> false
            }
        }) {
            val title = open
            // The page fills the window and runs on under the sidebar's glass (its content starts at PageStart).
            Box(Modifier.fillMaxSize().wavesBackground(art)) {
                CompositionLocalProvider(app.opentv.ui.LocalSharedHeroSize provides app.opentv.ui.SharedHeroSize(.52f, 300.dp, 480.dp, fadeOut = true),
                    app.opentv.ui.LocalSharedPageStart provides PageStart) { when {
                    title != null -> key(title.key) { MediaPage(title, onArt = { art = it }, onPlay = onPlay, onOpen = { open = it }) }
                    query.isNotBlank() -> SearchResults(query, onOpen = { open = it }, onArt = { art = it })
                    destination == Destination.MOVIES -> HomeScreen("movies", { open = it }, { art = it }, startHave)
                    destination == Destination.SHOWS -> HomeScreen("shows", { open = it }, { art = it }, startHave)
                    destination == Destination.LIBRARY -> LibraryScreen(onOpen = { open = it }, onArt = { art = it })
                    else -> Placeholder("Live TV comes next on desktop.")
                } }
            }
            DesktopSidebar(destination, ::select, query, { query = it; if (it.isNotEmpty()) open = null }, searchFocus,
                watching, onResume = { w -> w.play?.let(onPlay) ?: run { query = ""; open = w.title } },
                Modifier.padding(start = SidebarGap, top = SidebarGap, bottom = SidebarGap))
            if (title != null) Box(Modifier.padding(start = PageStart + 20.dp, top = 20.dp)) {
                TooltipArea("Back (Esc)") { GlassCircle(Icons.AutoMirrored.Filled.ArrowBack, "Back", onClick = { open = null }) }
            }
            LaunchedEffect(searchRequest) { if (searchRequest > 0) runCatching { searchFocus.requestFocus() } }
        }
    }
    }
}

// ---- Movies / Shows home --------------------------------------------------------------------

@Composable
private fun HomeScreen(key: String, onOpen: (Title) -> Unit, onArt: (String?) -> Unit, startHave: SharedHave = SharedHave.ALL) {
    // Shown at once from the session's copy; refreshed quietly on each visit.
    var error by remember(key) { mutableStateOf<String?>(null) }
    LaunchedEffect(key) { HomeCache.refresh(key).onFailure { error = it.message ?: it.toString(); it.printStackTrace() } }
    LaunchedEffect(key) { HomeCache.refreshOwned() }
    val h = HomeCache.homes[key]
    if (h == null) { if (error != null) Placeholder("Couldn't load: $error") else Loading(); return }
    val allOwned = HomeCache.owned
    val owned = remember(allOwned, key) { allOwned.orEmpty().filter { it.first.isShow == (key == "shows") } }
    val ownedKeys = remember(owned) { owned.map { ownKey(it.first.title, it.first.year) }.toSet() }
    // The featured titles' logo art, fetched once each (TMDB details, which the title page then reuses).
    LaunchedEffect(h) { HomeCache.fetchLogos(h.featured) }
    val logos = HomeCache.logos.toMap()
    val originals = remember(h, owned) { (h.featured + h.sections.flatMap { it.items } + h.all + owned.map { it.first }).associateBy { it.key } }
    val shared = remember(h, ownedKeys, logos) {
        fun Title.shared() = SharedMediaCard(this.key, title, poster, backdrop, year, rating, overview, rank, network, networkLogo, status, quality,
            owned = ownKey(title, year) in ownedKeys, logo = logos[this.key])
        SharedMediaHome(
            featured = h.featured.map { it.shared() },
            sections = h.sections.map { section -> SharedMediaShelf(section.title.lowercase(), section.title,
                if (section.wide) SharedMediaShelfStyle.WIDE else SharedMediaShelfStyle.POSTERS, section.items.map { it.shared() }) }
                .let { list ->
                    if (owned.isEmpty()) list
                    else list.take(1) + SharedMediaShelf("server-recent", "Recently added to your server", SharedMediaShelfStyle.POSTERS,
                        owned.take(20).map { it.first.shared().copy(owned = false) }) + list.drop(1)
                },
            allTitle = if (key == "shows") "All shows" else "All movies",
            all = h.all.map { it.shared() },
        )
    }
    var browse by remember(key) { mutableStateOf(SharedBrowse(startHave)) }
    val counts = mapOf(SharedHave.SERVER to owned.size, SharedHave.DOWNLOADED to null)
    var genre by remember(key) { mutableStateOf<String?>(null) }
    val genres = remember(owned) { owned.flatMap { it.first.genres }.groupingBy { it }.eachCount().entries.sortedByDescending { it.value }.map { it.key } }
    val list = remember(owned, browse, genre) {
        owned.filter { genre == null || genre in it.first.genres }
            .map { (t, added) -> SharedSortable(t, t.title, t.year, t.rating, added) }.sortedFor(browse.sort)
    }
    val bar: androidx.compose.foundation.lazy.grid.LazyGridScope.() -> Unit = {
        item(key = "browse-bar", span = { GridItemSpan(maxLineSpan) }) {
            SharedBrowseBar(browse, counts, { browse = it }) { SharedGenreMenu(genres, genre) { genre = it } }
        }
    }
    if (!browse.active) {
        SharedMediaHomeScreen(shared, wash = { Canvas },
            onOpen = { originals[it.key]?.let(onOpen) },
            onFeaturedChange = { onArt(it.backdrop ?: it.poster) }, afterHero = bar)
        return
    }
    LaunchedEffect(list.firstOrNull()?.key) { list.firstOrNull()?.let { onArt(it.backdrop ?: it.poster) } }
    LazyVerticalGrid(GridCells.Adaptive(150.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(start = PageStart + 24.dp, end = 24.dp, top = HeaderSpace + 8.dp, bottom = 48.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        bar()
        if (list.isEmpty()) item(span = { GridItemSpan(maxLineSpan) }) { SharedBrowseEmpty("Nothing here yet.") }
        items(list, key = { it.key }) { t -> PosterCard(t) { onOpen(t) } }
    }
}

@Composable
private fun SectionTitle(text: String, modifier: Modifier = Modifier) =
    Text(text, color = Ink, fontSize = 20.sp, fontWeight = FontWeight.SemiBold, modifier = modifier)

/** Art fades out to the left (behind the text) and at the bottom, into the waves page. */
private fun Modifier.fadeEdges() = graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen).drawWithContent {
    drawContent()
    drawRect(Brush.horizontalGradient(0f to Color.Black.copy(alpha = .15f), 0.45f to Color.Black, 1f to Color.Black), blendMode = BlendMode.DstIn)
    drawRect(Brush.verticalGradient(0.55f to Color.Black, 1f to Color.Transparent), blendMode = BlendMode.DstIn)
}

@Composable
private fun PillButton(label: String, icon: ImageVector, primary: Boolean, onClick: () -> Unit) {
    Row(Modifier.height(46.dp).clip(RoundedCornerShape(50)).background(if (primary) Color.White else Color.White.copy(alpha = .16f))
        .border(1.dp, if (primary) Color.Transparent else Color.White.copy(alpha = .25f), RoundedCornerShape(50))
        .clickable(onClick = onClick).padding(horizontal = 22.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(icon, null, tint = if (primary) Color.Black else Color.White, modifier = Modifier.size(20.dp))
        Spacer(Modifier.width(8.dp))
        Text(label, color = if (primary) Color.Black else Color.White, fontWeight = FontWeight.SemiBold)
    }
}

/** Matches a catalogue title to one of your own: same name (letters and digits only) and year. */
private fun ownKey(title: String, year: Int?) = title.lowercase().filter(Char::isLetterOrDigit) + "|" + (year ?: 0)

// ---- Cards ------------------------------------------------------------------------------------

private fun rating(r: Double?) = r?.takeIf { it > 0 }?.let { "★ " + String.format(Locale.getDefault(), "%.1f", it) }

private fun qualityBadge(rank: Int): String? = when { rank >= 500 -> "8K"; rank >= 400 -> "4K"; rank >= 200 -> "HD"; rank >= 100 -> "SD"; else -> null }

/** The shared poster card is used by Movies, Shows, Search and Library on desktop. */
@Composable
fun PosterCard(t: Title, onClick: () -> Unit) {
    SharedMediaPosterCard(t.sharedCard(), onClick = onClick)
}

@Composable
private fun WideCard(t: Title, modifier: Modifier, onClick: () -> Unit) {
    SharedMediaWideCard(t.sharedCard(), modifier, onClick)
}

private fun Title.sharedCard() = SharedMediaCard(key, title, poster, backdrop, year, rating, overview, rank, network, networkLogo, status, quality)

// ---- Search, Library -------------------------------------------------------------------------

@Composable
private fun SearchResults(query: String, onOpen: (Title) -> Unit, onArt: (String?) -> Unit) {
    var hits by remember { mutableStateOf<List<Title>?>(null) }
    LaunchedEffect(query) { delay(200); hits = DesktopCatalogue.search(query.trim()); onArt(hits?.firstOrNull()?.backdrop) }
    val h = hits ?: return Loading()
    if (h.isEmpty()) return Placeholder("Nothing matches “$query”")
    LazyVerticalGrid(GridCells.Adaptive(168.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(start = PageStart + 40.dp, end = 40.dp, top = HeaderSpace + 8.dp, bottom = 40.dp),
        horizontalArrangement = Arrangement.spacedBy(18.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        item(span = { GridItemSpan(maxLineSpan) }) { SectionTitle("Results for “$query”") }
        items(h, key = { it.key }) { PosterCard(it) { onOpen(it) } }
    }
}

private enum class OwnType(val label: String) { ALL("All"), MOVIES("Movies"), SHOWS("TV shows") }

/**
 * The session's copies of what pages show: both homes, your server's titles, the hero logos and Keep watching.
 * Pages draw from these at once and refresh them in the background, so switching Movies, Shows and Library never
 * shows a spinner after the first load.
 */
object HomeCache {
    val homes = mutableStateMapOf<String, Home>()
    var owned by mutableStateOf<List<Pair<Title, Long>>?>(null)
    val logos = mutableStateMapOf<String, String>()
    var watching by mutableStateOf<List<Watching>>(emptyList())

    suspend fun refresh(key: String): Result<Home> =
        runCatching { if (key == "shows") DesktopCatalogue.shows() else DesktopCatalogue.movies() }.onSuccess { if (homes[key] != it) homes[key] = it }

    suspend fun refreshOwned() {
        withContext(Dispatchers.IO) { ServerMedia.titles(quiet = true) }?.let { if (owned != it) owned = it }
    }

    suspend fun fetchLogos(titles: List<Title>) = titles.forEach { f ->
        if (f.key in logos) return@forEach
        f.tmdbId?.let { id -> (if (f.isShow) DesktopGraph.titleMeta.show(id) else DesktopGraph.titleMeta.movie(id))?.logo }?.let { logos[f.key] = it }
    }
}

/** Something you stopped part way through: what it is, where you are, and how to pick it up (null: open its page). */
data class Watching(val key: String, val title: Title, val name: String, val detail: String?, val art: String?, val progress: Float,
    val left: String?, val play: Playing?)

/**
 * What you're part way through, newest first: provider films and episodes, and your own files on the jaskTV server
 * ([mine]: the server's titles). Feeds Library's Continue watching and the sidebar's Keep watching.
 */
suspend fun continueWatching(mine: List<Title>): List<Watching> = withContext(Dispatchers.IO) {
    val db = DesktopGraph.database
    db.positions().forProfile(1L).sortedByDescending { it.updatedAtMillis }.filter { !it.isFinished }.mapNotNull { pos ->
        val progress = if (pos.durationMillis > 0) pos.positionMillis.toFloat() / pos.durationMillis else 0f
        val left = (pos.durationMillis - pos.positionMillis).takeIf { pos.durationMillis > 0 && it > 0 }?.let { ms ->
            val m = (ms / 60_000).toInt().coerceAtLeast(1); if (m >= 60) "${m / 60}h ${m % 60}m left" else "${m}m left" }
        // Your own files: the title they belong to, opened on the same page as from the library grid.
        if (pos.mediaKey.startsWith("own:")) {
            val fileId = pos.mediaKey.removePrefix("own:")
            return@mapNotNull mine.firstNotNullOfOrNull { t ->
                val i = t.files.indexOfFirst { it.id == fileId }.takeIf { it >= 0 } ?: return@firstNotNullOfOrNull null
                val f = t.files[i]
                Watching(pos.mediaKey, t, t.title, f.label.takeIf { t.isShow }, f.still ?: t.backdrop, progress, left,
                    if (t.isShow) ownEpisode(t, i) else Playing(f.url, t.title, f.mediaKey, intro = f.intro, credits = f.credits))
            }
        }
        val (kind, id) = pos.mediaKey.split(":", limit = 2).let { it[0] to (it.getOrNull(1)?.toLongOrNull() ?: return@mapNotNull null) }
        when (kind) {
            "movie" -> db.movies().byId(id)?.let { m ->
                val link = db.canonicalMovies().match(m.sourceId, m.streamId)
                val c = link?.tmdbId?.let { db.canonicalMovies().title(it) }
                val t = Title("movie:${c?.tmdbId ?: m.id}", c?.title ?: DesktopCatalogue.cleanTitle(m.name), c?.posterUrl ?: m.posterUrl,
                    c?.backdropUrl ?: m.backdropUrl, c?.year ?: m.year, c?.rating ?: m.rating, c?.synopsis ?: m.plot, tmdbId = c?.tmdbId, movieId = m.id)
                Watching(pos.mediaKey, t, t.title, null, t.backdrop, progress, left, m.streamUrl?.let { Playing(it, t.title, pos.mediaKey) })
            }
            "ep" -> db.episodes().byId(id)?.let { e ->
                db.series().byProviderId(e.sourceId, e.seriesId)?.let { s ->
                    // The show's TMDB name when it's matched ("Silo", not the provider's "-A+ - Silo (2023)").
                    val show = s.tmdbHint()?.let { db.canonicalShows().validated(it) }
                    val t = Title("series:${s.id}", show?.title ?: DesktopCatalogue.cleanTitle(s.name), show?.posterUrl ?: s.posterUrl,
                        show?.backdropUrl ?: s.backdropUrl, show?.year ?: s.year, show?.rating ?: s.rating, show?.synopsis ?: s.plot,
                        tmdbId = s.tmdbHint(), seriesId = s.id, isShow = true)
                    val episodes = db.episodes().forSeries(s.sourceId, s.seriesId).sortedWith(compareBy({ it.season }, { it.episodeNumber }))
                    val i = episodes.indexOfFirst { it.id == e.id }
                    Watching(pos.mediaKey, t, t.title, "S${e.season} E${e.episodeNumber}", e.stillUrl ?: s.backdropUrl, progress, left,
                        if (i >= 0) providerEpisode(t, episodes, i) else null)
                }
            }
            else -> null
        }
    }
}

/** Library, as on the phone: Continue watching as a row, then your own media from the jaskTV server as a poster grid. */
@Composable
private fun LibraryScreen(onOpen: (Title) -> Unit, onArt: (String?) -> Unit) {
    LaunchedEffect(Unit) { HomeCache.refreshOwned() }
    val ownedAdded = HomeCache.owned
    val items: List<Pair<Title, Float>>? = remember(HomeCache.watching) { HomeCache.watching.map { w ->
        w.title.copy(key = "lib-" + w.key, title = listOfNotNull(w.name, w.detail).joinToString("  ·  "), backdrop = w.art ?: w.title.backdrop) to w.progress
    } }
    val owned = ownedAdded?.map { it.first }
    var sort by remember { mutableStateOf(SharedSort.ADDED) }
    LaunchedEffect(items, owned) { onArt(items?.firstOrNull()?.first?.backdrop ?: owned?.firstOrNull()?.backdrop) }
    var type by remember { mutableStateOf(OwnType.ALL) }
    val list = items ?: return Loading()
    var genre by remember { mutableStateOf<String?>(null) }
    val genres = remember(ownedAdded) { ownedAdded.orEmpty().flatMap { it.first.genres }.groupingBy { it }.eachCount().entries.sortedByDescending { it.value }.map { it.key } }
    val mine = remember(ownedAdded, type, sort, genre) {
        ownedAdded.orEmpty().filter { (type == OwnType.ALL || it.first.isShow == (type == OwnType.SHOWS)) && (genre == null || genre in it.first.genres) }
            .map { (t, added) -> SharedSortable(t, t.title, t.year, t.rating, added) }.sortedFor(sort)
    }
    LazyVerticalGrid(GridCells.Adaptive(168.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(start = PageStart + 40.dp, end = 40.dp, top = HeaderSpace + 8.dp, bottom = 48.dp),
        horizontalArrangement = Arrangement.spacedBy(18.dp), verticalArrangement = Arrangement.spacedBy(22.dp)) {
        if (list.isNotEmpty()) {
            item(span = { GridItemSpan(maxLineSpan) }) { SectionTitle("Continue watching") }
            item(span = { GridItemSpan(maxLineSpan) }) {
                LazyRow(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    items(list, key = { it.first.key }) { (t, p) ->
                        Column(Modifier.width(300.dp)) {
                            WideCard(t, Modifier.fillMaxWidth()) { onOpen(t) }
                            Box(Modifier.padding(top = 8.dp).fillMaxWidth().height(3.dp).clip(RoundedCornerShape(2.dp)).background(Color.White.copy(alpha = .15f))) {
                                Box(Modifier.fillMaxHeight().fillMaxWidth(p.coerceIn(0f, 1f)).background(Color.White))
                            }
                        }
                    }
                }
            }
        }
        item(span = { GridItemSpan(maxLineSpan) }) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                SectionTitle("Your library")
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    OwnType.entries.forEach { o -> SharedChip(o.label, o == type) { type = o } }
                    SharedGenreMenu(genres, genre) { genre = it }
                    SharedSortMenu(sort) { sort = it }
                }
            }
        }
        when {
            owned == null -> item(span = { GridItemSpan(maxLineSpan) }) { Text("Loading your library…", color = Dim) }
            owned!!.isEmpty() -> item(span = { GridItemSpan(maxLineSpan) }) {
                Text("No jaskTV server with a library on this PC. Add folders on the server dashboard (http://localhost:7000/admin/library).", color = Dim)
            }
            else -> items(mine, key = { it.key }) { t -> PosterCard(t) { onOpen(t) } }
        }
    }
}

/** One of your own episodes, with the rest of the show after it as up next. */
internal fun ownEpisode(t: Title, index: Int): Playing {
    fun of(f: OwnedFile) = Playing(f.url, f.name?.takeUnless { Regex("(?i)^(episode|ep\\.?)\\s*\\d+$").matches(it.trim()) }
        ?.let { "${f.label} · $it" } ?: f.label, f.mediaKey, subtitle = t.title, intro = f.intro, credits = f.credits)
    val files = t.files
    return of(files[index]).copy(next = files.drop(index + 1).map(::of))
}

/** A provider episode, with the ones after it as up next. */
internal fun providerEpisode(t: Title, episodes: List<app.opentv.data.model.Episode>, index: Int): Playing {
    fun of(e: app.opentv.data.model.Episode) = Playing(e.streamUrl, "S${e.season} E${e.episodeNumber} · ${e.title}", "ep:${e.id}", subtitle = t.title)
    return of(episodes[index]).copy(next = episodes.drop(index + 1).map(::of))
}

/** Bumped when the player closes, so pages under it re-read saved positions. */
object PlaybackEnded { var count by mutableStateOf(0) }

// ---- Media page ---------------------------------------------------------------------------------

@Composable
private fun MediaPage(t: Title, onArt: (String?) -> Unit, onPlay: (Playing) -> Unit, onOpen: (Title) -> Unit) {
    val meta = DesktopGraph.titleMeta
    // TMDB's details (logo, tagline, age rating, runtime, cast, More like this), as the phone's media page shows them.
    var details by remember(t.key) { mutableStateOf(t.tmdbId?.let { meta.known(!t.isShow, it) }) }
    LaunchedEffect(t.key) { t.tmdbId?.let { id -> (if (t.isShow) meta.show(id) else meta.movie(id))?.let { details = it } } }
    val d = details
    LaunchedEffect(t.key, d?.backdrop) { onArt(t.backdrop ?: d?.backdrop ?: t.poster) }
    var episodes by remember(t.key) { mutableStateOf<List<app.opentv.data.model.Episode>>(emptyList()) }
    var streamUrl by remember(t.key) { mutableStateOf<String?>(null) }
    // Where you are in your own files: the Play button picks up the last one you watched.
    var ownPositions by remember(t.key) { mutableStateOf<Map<String, app.opentv.data.model.PlaybackPosition>>(emptyMap()) }
    LaunchedEffect(t.key, PlaybackEnded.count) {
        withContext(Dispatchers.IO) {
            val db = DesktopGraph.database
            if (t.files.isNotEmpty()) ownPositions = db.positions().forProfile(1L).filter { it.mediaKey.startsWith("own:") }.associateBy { it.mediaKey }
            t.files.takeIf { !t.isShow }?.firstOrNull()?.let { streamUrl = it.url }
            t.movieId?.let { streamUrl = db.movies().byId(it)?.streamUrl }
            t.seriesId?.let { id -> db.series().byId(id)?.let { s -> episodes = db.episodes().forSeries(s.sourceId, s.seriesId).sortedWith(compareBy({ it.season }, { it.episodeNumber })) } }
        }
    }
    // A show with nothing to play still shows its episodes, season by season, from TMDB.
    val playable = episodes.isNotEmpty() || t.files.isNotEmpty()
    var guideSeason by remember(t.key) { mutableStateOf(1) }
    var guide by remember(t.key) { mutableStateOf<List<app.opentv.catalogue.EpisodeMeta>>(emptyList()) }
    LaunchedEffect(t.key, guideSeason, playable) { if (t.isShow && !playable) t.tmdbId?.let { guide = meta.season(it, guideSeason) } }
    val scope = rememberCoroutineScope()
    val openRef: (app.opentv.catalogue.TitleRef) -> Unit = { ref -> scope.launch { onOpen(DesktopCatalogue.resolve(ref)) } }

    BoxWithConstraints(Modifier.fillMaxSize()) {
    val heroHeight = (maxHeight * .74f).coerceIn(440.dp, 680.dp)
    LazyVerticalGrid(GridCells.Adaptive(300.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(start = PageStart + 48.dp, end = 48.dp, bottom = 56.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        item(span = { GridItemSpan(maxLineSpan) }) {
            Box(Modifier.fillMaxWidth().height(heroHeight)) {
                AsyncImage((t.backdrop ?: d?.backdrop ?: t.poster)?.replace(Regex("/w\\d+/"), "/original/"), null, contentScale = ContentScale.Crop,
                    alignment = Alignment.TopCenter, modifier = Modifier.homeBleed(48.dp + PageStart, 48.dp).fillMaxSize().fadeEdges())
                Column(Modifier.align(Alignment.BottomStart).padding(bottom = 28.dp).widthIn(max = 720.dp)) {
                    TitleArt(t.title, d?.logo)
                    d?.tagline?.let {
                        Spacer(Modifier.height(12.dp))
                        Text(it, color = Color.White.copy(alpha = .78f), fontSize = 17.sp, fontStyle = androidx.compose.ui.text.font.FontStyle.Italic)
                    }
                    Spacer(Modifier.height(14.dp))
                    TitleFacts(t, d)
                    (d?.overview ?: t.overview)?.takeIf(String::isNotBlank)?.let {
                        Spacer(Modifier.height(14.dp))
                        Text(it, color = Color(0xFFDADADA), fontSize = 16.sp, lineHeight = 24.sp, maxLines = 4, overflow = TextOverflow.Ellipsis)
                    }
                    Spacer(Modifier.height(24.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        val first = episodes.firstOrNull()
                        val own = t.files.filter { ownPositions[it.mediaKey]?.isFinished == false }
                            .maxByOrNull { ownPositions[it.mediaKey]!!.updatedAtMillis }
                            ?: t.files.firstOrNull { ownPositions[it.mediaKey]?.isFinished != true } ?: t.files.firstOrNull()
                        val (url, key) = when {
                            streamUrl != null && t.movieId != null -> streamUrl to "movie:${t.movieId}"
                            first != null -> first.streamUrl to "ep:${first.id}"
                            own != null -> own.url to own.mediaKey
                            else -> null to null
                        }
                        if (url != null) PillButton(when {
                            first != null -> "Play S${first.season} E${first.episodeNumber}"
                            own != null && ownPositions[own.mediaKey]?.isFinished == false -> if (t.isShow) "Resume ${own.label}" else "Resume"
                            t.isShow && own != null -> "Play ${own.label}"
                            else -> "Watch now"
                        }, Icons.Default.PlayArrow, primary = true) {
                            onPlay(when {
                                first != null && streamUrl == null -> providerEpisode(t, episodes, 0)
                                own != null && t.isShow -> ownEpisode(t, t.files.indexOf(own))
                                else -> Playing(url, t.title, key, intro = own?.intro?.takeIf { _ -> streamUrl == null }, credits = own?.credits?.takeIf { _ -> streamUrl == null })
                            })
                        }
                        else Text("Not in your library or on your server", color = Dim, fontSize = 14.sp, modifier = Modifier.padding(vertical = 12.dp))
                    }
                }
            }
        }
        if (t.isShow && t.files.isNotEmpty()) {
            t.files.groupBy { it.season ?: 1 }.toSortedMap().forEach { (season, eps) ->
                item(span = { GridItemSpan(maxLineSpan) }) { SectionTitle(if (season == 0) "Specials" else "Season $season", Modifier.padding(top = 8.dp)) }
                items(eps, key = { "own-${it.url}" }) { e ->
                    val number = if (season == 0) "Special ${e.episode ?: ""}".trim() else "${e.episode ?: "?"}"
                    val name = e.name?.takeUnless { Regex("(?i)^(episode|ep\\.?)\\s*\\d+$").matches(it.trim()) }
                    EpisodeCard(e.still ?: t.backdrop, if (name != null) "$number. $name" else if (season == 0) number else "Episode $number", e.overview,
                        ownPositions[e.mediaKey]?.takeIf { it.durationMillis > 0 }?.let { if (it.isFinished) 1f else it.positionMillis.toFloat() / it.durationMillis }) {
                        onPlay(ownEpisode(t, t.files.indexOf(e)))
                    }
                }
            }
        }
        if (episodes.isNotEmpty()) {
            episodes.groupBy { it.season }.forEach { (season, eps) ->
                item(span = { GridItemSpan(maxLineSpan) }) { SectionTitle(if (season == 0) "Specials" else "Season $season", Modifier.padding(top = 8.dp)) }
                items(eps, key = { "ep-${it.id}" }) { e ->
                    EpisodeCard(e.stillUrl ?: t.backdrop, "${e.episodeNumber}. ${e.title}", e.plot) { onPlay(providerEpisode(t, episodes, episodes.indexOf(e))) }
                }
            }
        }
        val seasons = d?.seasons ?: 0
        if (t.isShow && !playable && seasons > 0) {
            item(span = { GridItemSpan(maxLineSpan) }) {
                Column(Modifier.padding(top = 8.dp)) {
                    SectionTitle("Episodes")
                    Spacer(Modifier.height(12.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        (1..seasons).forEach { n -> SeasonChip("Season $n", n == guideSeason) { guideSeason = n } }
                    }
                }
            }
            items(guide, key = { "guide-${it.season}-${it.number}" }) { e ->
                EpisodeCard(e.still ?: t.backdrop, "${e.number}. ${e.name ?: "Episode ${e.number}"}", e.overview, onClick = null)
            }
        }
        if (d != null) {
            if (d.cast.isNotEmpty()) item(span = { GridItemSpan(maxLineSpan) }) {
                Column(Modifier.padding(top = 12.dp)) {
                    SectionTitle("Cast")
                    Spacer(Modifier.height(14.dp))
                    LazyRow(Modifier.homeBleed(48.dp + PageStart, 48.dp), contentPadding = PaddingValues(start = 48.dp + PageStart, end = 48.dp),
                        horizontalArrangement = Arrangement.spacedBy(18.dp)) {
                        items(d.cast, key = { "cast-${it.id}" }) { p -> CastCard(p) }
                    }
                }
            }
            if (d.collection.size > 1) item(span = { GridItemSpan(maxLineSpan) }) { RefShelf(d.collectionName ?: "The collection", d.collection, openRef) }
            if (d.recommendations.isNotEmpty()) item(span = { GridItemSpan(maxLineSpan) }) { RefShelf("More like this", d.recommendations, openRef) }
            item(span = { GridItemSpan(maxLineSpan) }) { AboutTitle(d) }
        }
    }
    }
}

/** The title as its logo art (TMDB), or as text while it loads, when there's none, or when it fails. */
@Composable
private fun TitleArt(title: String, logo: String?) {
    var failed by remember(logo) { mutableStateOf(false) }
    var shown by remember(logo) { mutableStateOf(false) }
    val alpha by androidx.compose.animation.core.animateFloatAsState(if (shown) 1f else 0f, tween(260), label = "logo")
    val text = @Composable { m: Modifier -> Text(title, color = Color.White, fontSize = 52.sp, fontWeight = FontWeight.Black, lineHeight = 54.sp,
        maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = m) }
    if (logo == null || failed) { text(Modifier); return }
    Box(Modifier.widthIn(max = 480.dp).fillMaxWidth().height(150.dp), contentAlignment = Alignment.BottomStart) {
        if (alpha < 1f) text(Modifier.graphicsLayer { this.alpha = 1f - alpha })
        AsyncImage(logo, title, contentScale = ContentScale.Fit, alignment = Alignment.BottomStart,
            onSuccess = { shown = true }, onError = { failed = true }, modifier = Modifier.matchParentSize().graphicsLayer { this.alpha = alpha })
    }
}

/** Year · age rating · runtime or seasons · genres · score · quality · network · status, on one line. */
@Composable
private fun TitleFacts(t: Title, d: app.opentv.catalogue.TitleDetails?) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        d?.ageRating?.let {
            Text(it, color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.SemiBold,
                modifier = Modifier.border(1.dp, Color.White.copy(alpha = .55f), RoundedCornerShape(4.dp)).padding(horizontal = 6.dp, vertical = 1.dp))
            Spacer(Modifier.width(12.dp))
        }
        val length = d?.runtimeMinutes?.takeIf { !t.isShow }?.let { if (it >= 60) "${it / 60}h ${it % 60}m" else "${it}m" }
            ?: d?.seasons?.takeIf { t.isShow }?.let { if (it == 1) "1 season" else "$it seasons" }
        val facts = listOfNotNull(t.year?.toString(), length, d?.genres?.take(3)?.joinToString(", ")?.ifBlank { null },
            rating(d?.tmdbScore ?: t.rating), qualityBadge(t.quality), t.network ?: d?.networks?.firstOrNull(), t.status ?: d?.status)
        Text(facts.joinToString("  ·  "), color = Color(0xFFE2E2E2), fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun EpisodeCard(art: String?, title: String, overview: String?, progress: Float? = null, onClick: (() -> Unit)?) {
    val hover = remember { MutableInteractionSource() }
    val hovered by hover.collectIsHoveredAsState()
    Column(Modifier.clip(RoundedCornerShape(12.dp)).hoverable(hover).then(if (onClick != null) Modifier.clickable(hover, null, onClick = onClick) else Modifier)) {
        Box(Modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(RoundedCornerShape(12.dp)).background(Color(0xFF26231F))
            .border(if (hovered && onClick != null) 2.dp else 0.dp, if (hovered && onClick != null) Color.White.copy(alpha = .85f) else Color.Transparent, RoundedCornerShape(12.dp))) {
            AsyncImage(art, null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
            progress?.let { p ->
                Box(Modifier.align(Alignment.BottomStart).fillMaxWidth().height(3.dp).background(Color.White.copy(alpha = .2f))) {
                    Box(Modifier.fillMaxHeight().fillMaxWidth(p).background(Color.White))
                }
            }
        }
        Text(title, color = Ink, fontWeight = FontWeight.Medium, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 10.dp))
        overview?.let { Text(it, color = Dim, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 2.dp)) }
    }
}

@Composable
private fun SeasonChip(label: String, selected: Boolean, onClick: () -> Unit) {
    val shape = RoundedCornerShape(50)
    Text(label, color = if (selected) Color.Black else Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold,
        modifier = Modifier.clip(shape).background(if (selected) Color.White else Color.White.copy(alpha = .1f))
            .border(1.dp, Color.White.copy(alpha = if (selected) 0f else .18f), shape).clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 8.dp))
}

@Composable
private fun CastCard(p: app.opentv.catalogue.CreditPerson) {
    Column(Modifier.width(112.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Box(Modifier.size(104.dp).clip(CircleShape).background(Color(0xFF2A2825)), contentAlignment = Alignment.Center) {
            if (p.photo != null) AsyncImage(p.photo, p.name, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
            else Text(p.name.split(" ").mapNotNull { it.firstOrNull()?.uppercase() }.take(2).joinToString(""), color = Dim, fontSize = 24.sp, fontWeight = FontWeight.SemiBold)
        }
        Text(p.name, color = Ink, fontSize = 14.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 10.dp))
        p.role?.let { Text(it, color = Dim, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis) }
    }
}

/** A row of titles TMDB links to this one; opening one finds it in your library if it's there. */
@Composable
private fun RefShelf(title: String, refs: List<app.opentv.catalogue.TitleRef>, onOpen: (app.opentv.catalogue.TitleRef) -> Unit) {
    Column(Modifier.padding(top = 12.dp)) {
        SectionTitle(title)
        Spacer(Modifier.height(14.dp))
        LazyRow(Modifier.homeBleed(48.dp + PageStart, 48.dp), contentPadding = PaddingValues(start = 48.dp + PageStart, end = 48.dp),
            horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            items(refs, key = { "ref-${it.key}" }) { r ->
                Box(Modifier.width(158.dp)) {
                    PosterCard(Title(r.key, r.title, r.poster, null, r.year, r.rating, null, isShow = !r.movie)) { onOpen(r) }
                }
            }
        }
    }
}

/** Who made it, what's next for a show, and one representative review. */
@Composable
private fun AboutTitle(d: app.opentv.catalogue.TitleDetails) {
    val rows = listOfNotNull(
        d.crew.groupBy { it.role }.entries.firstOrNull()?.let { (role, people) -> (role ?: "By") to people.joinToString(", ") { it.name } },
        d.genres.takeIf { it.isNotEmpty() }?.let { "Genres" to it.joinToString(", ") },
        d.nextEpisode?.let { "Next episode" to it },
        d.networks.takeIf { it.isNotEmpty() }?.let { "On" to it.joinToString(", ") },
        d.votes?.takeIf { it > 0 }?.let { "TMDB" to (rating(d.tmdbScore)?.let { r -> "$r from $it votes" } ?: "$it votes") },
    )
    if (rows.isEmpty() && d.review == null) return
    Row(Modifier.padding(top = 20.dp).fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(48.dp)) {
        Column(Modifier.weight(1f)) {
            SectionTitle("About")
            Spacer(Modifier.height(12.dp))
            rows.forEach { (label, value) ->
                Row(Modifier.padding(vertical = 5.dp)) {
                    Text(label, color = Dim, fontSize = 14.sp, modifier = Modifier.width(130.dp))
                    Text(value, color = Ink, fontSize = 14.sp)
                }
            }
        }
        d.review?.let { r ->
            Column(Modifier.weight(1f).clip(RoundedCornerShape(16.dp)).background(Color.White.copy(alpha = .06f))
                .border(1.dp, Color.White.copy(alpha = .1f), RoundedCornerShape(16.dp)).padding(20.dp)) {
                Text("“${r.text}”", color = Color(0xFFDADADA), fontSize = 14.sp, lineHeight = 21.sp, maxLines = 8, overflow = TextOverflow.Ellipsis)
                Spacer(Modifier.height(10.dp))
                Text(listOfNotNull(r.author, r.rating?.let { "★ %.0f/10".format(it) }).joinToString("  ·  "), color = Dim, fontSize = 13.sp)
            }
        }
    }
}

// ---- Small states ---------------------------------------------------------------------------------

@Composable
private fun Loading() = Box(Modifier.fillMaxSize().padding(start = PageStart), contentAlignment = Alignment.Center) { CircularProgressIndicator(color = Ink) }

@Composable
private fun Placeholder(text: String) = Box(Modifier.fillMaxSize().padding(start = PageStart), contentAlignment = Alignment.Center) { Text(text, color = Dim, fontSize = 16.sp) }
