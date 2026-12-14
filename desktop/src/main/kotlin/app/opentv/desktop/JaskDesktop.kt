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
import app.opentv.ui.SharedMediaCard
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

/** The jaskTV desktop app: sidebar, ambient waves background, Movies/Shows homes, search and media pages. */
@Composable
fun JaskDesktopApp(onPlay: (url: String, title: String, key: String?) -> Unit, start: Destination = Destination.MOVIES, startHave: SharedHave = SharedHave.ALL,
    startOpen: Title? = null) {
    var destination by remember { mutableStateOf(start) }
    var query by remember { mutableStateOf("") }
    var open by remember { mutableStateOf(startOpen) }
    var art by remember { mutableStateOf<String?>(null) }
    CompositionLocalProvider(LocalLayoutClass provides LayoutClass.TABLET) {
    MaterialTheme(colorScheme = darkColorScheme(background = Canvas, surface = Color(0xFF1B1A19), primary = Ink, onPrimary = Canvas)) {
        Row(Modifier.fillMaxSize().background(Canvas)) {
            Sidebar(destination, query, { query = it }) { destination = it; open = null; query = "" }
            Box(Modifier.weight(1f).fillMaxHeight().wavesBackground(art)) {
                val title = open
                when {
                    title != null -> MediaPage(title, onBack = { open = null }, onArt = { art = it }, onPlay = onPlay)
                    query.isNotBlank() -> SearchResults(query, onOpen = { open = it }, onArt = { art = it })
                    destination == Destination.MOVIES -> HomeScreen("movies", { DesktopCatalogue.movies() }, { open = it }, { art = it }, startHave)
                    destination == Destination.SHOWS -> HomeScreen("shows", { DesktopCatalogue.shows() }, { open = it }, { art = it }, startHave)
                    destination == Destination.LIBRARY -> LibraryScreen(onOpen = { open = it }, onArt = { art = it })
                    else -> Placeholder("Live TV comes next on desktop.")
                }
            }
        }
    }
}

}

// ---- Sidebar -------------------------------------------------------------------------------

private val wordmark: ImageVector? by lazy {
    runCatching { useResource("jask_wordmark.xml") { loadXmlImageVector(InputSource(it), Density(1f)) } }.getOrNull()
}

@Composable
private fun Sidebar(current: Destination, query: String, onQuery: (String) -> Unit, onSelect: (Destination) -> Unit) {
    Column(Modifier.width(232.dp).fillMaxHeight().background(Color(0xFF080808)).padding(horizontal = 16.dp, vertical = 22.dp)) {
        wordmark?.let { Icon(it, "jaskTV", tint = Ink, modifier = Modifier.padding(start = 8.dp).height(22.dp).width(128.dp)) }
            ?: Text("jaskTV", color = Ink, fontWeight = FontWeight.Black, fontSize = 22.sp)
        Spacer(Modifier.height(26.dp))
        Row(Modifier.fillMaxWidth().height(40.dp).clip(RoundedCornerShape(50)).background(Color.White.copy(alpha = .08f)).padding(horizontal = 14.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Outlined.Search, null, tint = Dim, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(8.dp))
            Box(Modifier.weight(1f)) {
                if (query.isEmpty()) Text("Search", color = Dim, fontSize = 14.sp)
                BasicTextField(query, onQuery, singleLine = true, textStyle = LocalTextStyle.current.copy(color = Ink, fontSize = 14.sp),
                    cursorBrush = SolidColor(Ink), modifier = Modifier.fillMaxWidth())
            }
        }
        Spacer(Modifier.height(20.dp))
        Destination.entries.forEach { d ->
            val selected = d == current
            Row(Modifier.fillMaxWidth().height(44.dp).clip(RoundedCornerShape(12.dp))
                .background(if (selected) Color.White.copy(alpha = .12f) else Color.Transparent)
                .clickable { onSelect(d) }.padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(d.icon, null, tint = if (selected) Ink else Dim, modifier = Modifier.size(20.dp))
                Spacer(Modifier.width(12.dp))
                Text(d.label, color = if (selected) Ink else Dim, fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal)
            }
            Spacer(Modifier.height(4.dp))
        }
        Spacer(Modifier.weight(1f))
        // The jaskTV server this PC reads its own media from: a dot for whether it answers, and what it holds.
        var server by remember { mutableStateOf<Pair<Int, Int>?>(null) }
        var checked by remember { mutableStateOf(false) }
        LaunchedEffect(Unit) {
            while (true) {
                val titles = withContext(Dispatchers.IO) { ServerMedia.titles(quiet = true) }
                server = titles?.let { list -> list.count { !it.first.isShow } to list.count { it.first.isShow } }
                checked = true
                delay(60_000)
            }
        }
        Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Color.White.copy(alpha = .05f)).padding(12.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(8.dp).clip(CircleShape).background(when {
                !checked -> Dim
                server != null -> Color(0xFF7BD88F)
                else -> Color(0xFFE5806B)
            }))
            Spacer(Modifier.width(10.dp))
            Column {
                Text("jaskTV server", color = Ink, fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
                val s = server
                Text(when {
                    !checked -> "Looking…"
                    s == null -> "Not running on this PC"
                    else -> "${s.first} movies · ${s.second} shows"
                }, color = Dim, fontSize = 11.sp)
            }
        }
    }
}

// ---- Movies / Shows home --------------------------------------------------------------------

@Composable
private fun HomeScreen(key: String, load: suspend () -> Home, onOpen: (Title) -> Unit, onArt: (String?) -> Unit, startHave: SharedHave = SharedHave.ALL) {
    var home by remember(key) { mutableStateOf<Home?>(null) }
    var error by remember(key) { mutableStateOf<String?>(null) }
    LaunchedEffect(key) { runCatching { load() }.onSuccess { home = it }.onFailure { error = it.message ?: it.toString(); it.printStackTrace() } }
    val h = home
    if (h == null) { if (error != null) Placeholder("Couldn't load: $error") else Loading(); return }
    var owned by remember(key) { mutableStateOf<List<Pair<Title, Long>>>(emptyList()) }
    LaunchedEffect(key) { owned = withContext(Dispatchers.IO) { ServerMedia.titles() }.filter { it.first.isShow == (key == "shows") } }
    val ownedKeys = remember(owned) { owned.map { ownKey(it.first.title, it.first.year) }.toSet() }
    val originals = remember(h, owned) { (h.featured + h.sections.flatMap { it.items } + h.all + owned.map { it.first }).associateBy { it.key } }
    val shared = remember(h, ownedKeys) {
        fun Title.shared() = SharedMediaCard(this.key, title, poster, backdrop, year, rating, overview, rank, network, networkLogo, status, quality,
            owned = ownKey(title, year) in ownedKeys)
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
    LazyVerticalGrid(GridCells.Adaptive(150.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 28.dp, bottom = 48.dp),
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
    LazyVerticalGrid(GridCells.Adaptive(168.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(40.dp),
        horizontalArrangement = Arrangement.spacedBy(18.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        item(span = { GridItemSpan(maxLineSpan) }) { SectionTitle("Results for “$query”") }
        items(h, key = { it.key }) { PosterCard(it) { onOpen(it) } }
    }
}

private enum class OwnType(val label: String) { ALL("All"), MOVIES("Movies"), SHOWS("TV shows") }

/** Library, as on the phone: Continue watching as a row, then your own media from the jaskTV server as a poster grid. */
@Composable
private fun LibraryScreen(onOpen: (Title) -> Unit, onArt: (String?) -> Unit) {
    var items by remember { mutableStateOf<List<Pair<Title, Float>>?>(null) }
    var ownedAdded by remember { mutableStateOf<List<Pair<Title, Long>>?>(null) }
    LaunchedEffect(PlaybackEnded.count) {
        val mine = withContext(Dispatchers.IO) { ServerMedia.titles(quiet = true) }
        ownedAdded = mine.orEmpty()
        items = withContext(Dispatchers.IO) {
            val db = DesktopGraph.database
            db.positions().forProfile(1L).sortedByDescending { it.updatedAtMillis }.filter { !it.isFinished }.mapNotNull { pos ->
                val progress = if (pos.durationMillis > 0) pos.positionMillis.toFloat() / pos.durationMillis else 0f
                // Your own files: the title they belong to, opened on the same page as from the library grid.
                if (pos.mediaKey.startsWith("own:")) {
                    val fileId = pos.mediaKey.removePrefix("own:")
                    return@mapNotNull mine.orEmpty().firstNotNullOfOrNull { (t, _) ->
                        t.files.firstOrNull { it.id == fileId }?.let { f ->
                            t.copy(key = "lib-" + pos.mediaKey, title = if (t.isShow) "${t.title}  ·  ${f.label}" else t.title) to progress
                        }
                    }
                }
                val (kind, id) = pos.mediaKey.split(":", limit = 2).let { it[0] to (it.getOrNull(1)?.toLongOrNull() ?: return@mapNotNull null) }
                when (kind) {
                    "movie" -> db.movies().byId(id)?.let { m ->
                        val link = db.canonicalMovies().match(m.sourceId, m.streamId)
                        val c = link?.tmdbId?.let { db.canonicalMovies().title(it) }
                        Title("lib-" + pos.mediaKey, c?.title ?: DesktopCatalogue.cleanTitle(m.name), c?.posterUrl ?: m.posterUrl, c?.backdropUrl ?: m.backdropUrl,
                            c?.year ?: m.year, c?.rating ?: m.rating, c?.synopsis ?: m.plot, movieId = m.id) to progress
                    }
                    "ep" -> db.episodes().byId(id)?.let { e ->
                        db.series().byProviderId(e.sourceId, e.seriesId)?.let { s ->
                            Title("lib-" + pos.mediaKey, DesktopCatalogue.cleanTitle(s.name) + "  ·  S${e.season} E${e.episodeNumber}", s.posterUrl,
                                e.stillUrl ?: s.backdropUrl, s.year, s.rating, e.plot ?: s.plot, seriesId = s.id, isShow = true) to progress
                        }
                    }
                    else -> null
                }
            }
        }
    }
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
    LazyVerticalGrid(GridCells.Adaptive(168.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(start = 40.dp, end = 40.dp, top = 28.dp, bottom = 48.dp),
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

/** Bumped when the player closes, so pages under it re-read saved positions. */
object PlaybackEnded { var count by mutableStateOf(0) }

// ---- Media page ---------------------------------------------------------------------------------

@Composable
private fun MediaPage(t: Title, onBack: () -> Unit, onArt: (String?) -> Unit, onPlay: (String, String, String?) -> Unit) {
    LaunchedEffect(t.key) { onArt(t.backdrop ?: t.poster) }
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
    LazyVerticalGrid(GridCells.Adaptive(300.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(start = 40.dp, end = 40.dp, bottom = 48.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        item(span = { GridItemSpan(maxLineSpan) }) {
            Box(Modifier.fillMaxWidth().height(560.dp)) {
                AsyncImage((t.backdrop ?: t.poster)?.replace("/w1280/", "/original/"), null, contentScale = ContentScale.Crop,
                    alignment = Alignment.TopCenter, modifier = Modifier.fillMaxSize().fadeEdges())
                Box(Modifier.padding(top = 20.dp).size(42.dp).clip(CircleShape).background(Color.Black.copy(alpha = .45f)).clickable(onClick = onBack),
                    contentAlignment = Alignment.Center) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back", tint = Color.White) }
                Row(Modifier.align(Alignment.BottomStart).padding(bottom = 30.dp), verticalAlignment = Alignment.Bottom) {
                    AsyncImage(t.poster, null, contentScale = ContentScale.Crop,
                        modifier = Modifier.width(200.dp).aspectRatio(2f / 3f).shadow(18.dp, RoundedCornerShape(12.dp)).clip(RoundedCornerShape(12.dp)))
                    Spacer(Modifier.width(28.dp))
                    Column(Modifier.widthIn(max = 720.dp)) {
                        Text(t.title, color = Color.White, fontSize = 46.sp, fontWeight = FontWeight.Black, lineHeight = 48.sp)
                        Spacer(Modifier.height(8.dp))
                        Text(listOfNotNull(t.year?.toString(), t.network, t.status, rating(t.rating), qualityBadge(t.quality)).joinToString("  ·  "),
                            color = Color(0xFFDADADA), fontSize = 15.sp)
                        t.overview?.let { Spacer(Modifier.height(12.dp)); Text(it, color = Color(0xFFD0D0D0), fontSize = 15.sp, lineHeight = 22.sp, maxLines = 5, overflow = TextOverflow.Ellipsis) }
                        Spacer(Modifier.height(20.dp))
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
                            PillButton(when {
                                first != null -> "Play S${first.season} E${first.episodeNumber}"
                                own != null && ownPositions[own.mediaKey]?.isFinished == false -> if (t.isShow) "Resume ${own.label}" else "Resume"
                                t.isShow && own != null -> "Play ${own.label}"
                                else -> "Watch now"
                            }, Icons.Default.PlayArrow, primary = true) { url?.let { onPlay(it, t.title, key) } }
                        }
                    }
                }
            }
        }
        if (t.isShow && t.files.isNotEmpty()) {
            t.files.groupBy { it.season ?: 1 }.toSortedMap().forEach { (season, eps) ->
                item(span = { GridItemSpan(maxLineSpan) }) { SectionTitle(if (season == 0) "Specials" else "Season $season", Modifier.padding(top = 8.dp)) }
                items(eps, key = { "own-${it.url}" }) { e ->
                    Column(Modifier.clip(RoundedCornerShape(12.dp)).clickable { onPlay(e.url, "${t.title} · ${e.label}", e.mediaKey) }) {
                        Box(Modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(RoundedCornerShape(12.dp)).background(Color(0xFF26231F))) {
                            AsyncImage(e.still ?: t.backdrop, null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
                            ownPositions[e.mediaKey]?.takeIf { it.durationMillis > 0 }?.let { pos ->
                                Box(Modifier.align(Alignment.BottomStart).fillMaxWidth().height(3.dp).background(Color.White.copy(alpha = .2f))) {
                                    Box(Modifier.fillMaxHeight().fillMaxWidth(if (pos.isFinished) 1f else pos.positionMillis.toFloat() / pos.durationMillis).background(Color.White))
                                }
                            }
                        }
                        val number = if (season == 0) "Special ${e.episode ?: ""}".trim() else "${e.episode ?: "?"}"
                        val name = e.name?.takeUnless { Regex("(?i)^(episode|ep\\.?)\\s*\\d+$").matches(it.trim()) }
                        Text(if (name != null) "$number. $name" else if (season == 0) number else "Episode $number", color = Ink,
                            fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 8.dp))
                        e.overview?.let { Text(it, color = Dim, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis) }
                    }
                }
            }
        }
        if (episodes.isNotEmpty()) {
            episodes.groupBy { it.season }.forEach { (season, eps) ->
                item(span = { GridItemSpan(maxLineSpan) }) { SectionTitle(if (season == 0) "Specials" else "Season $season", Modifier.padding(top = 8.dp)) }
                items(eps, key = { "ep-${it.id}" }) { e ->
                    Column(Modifier.clip(RoundedCornerShape(12.dp)).clickable { onPlay(e.streamUrl, "${t.title} · S${e.season} E${e.episodeNumber}", "ep:${e.id}") }) {
                        Box(Modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(RoundedCornerShape(12.dp)).background(Color(0xFF26231F))) {
                            AsyncImage(e.stillUrl ?: t.backdrop, null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
                        }
                        Text("${e.episodeNumber}. ${e.title}", color = Ink, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(top = 8.dp))
                        e.plot?.let { Text(it, color = Dim, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis) }
                    }
                }
            }
        }
    }
}

// ---- Small states ---------------------------------------------------------------------------------

@Composable
private fun Loading() = Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator(color = Ink) }

@Composable
private fun Placeholder(text: String) = Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Text(text, color = Dim, fontSize = 16.sp) }
