package app.opentv.ui.library

import android.text.format.Formatter
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Sort
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.viewmodel.compose.viewModel
import app.opentv.R
import app.opentv.account.ServerMediaLibrary
import app.opentv.data.model.Channel
import app.opentv.data.model.Movie
import app.opentv.data.model.Series
import app.opentv.ui.JaskAmbientFrom
import app.opentv.ui.JaskGlassCircle
import app.opentv.ui.JaskGlassSurface
import app.opentv.ui.JaskMenu
import app.opentv.ui.JaskMenuItem
import app.opentv.ui.JaskPageTopEffect
import app.opentv.ui.LayoutClass
import app.opentv.ui.LocalJaskContentPadding
import app.opentv.ui.LocalJaskFilterRequest
import app.opentv.ui.LocalLayoutClass
import app.opentv.ui.jaskFocusEntry
import app.opentv.ui.jaskFocusLift
import app.opentv.ui.jaskFocusRing
import app.opentv.ui.jaskShelf
import app.opentv.ui.jaskShelfItem
import app.opentv.ui.jaskWheelScroll
import app.opentv.ui.rememberJaskShelfFocus
import app.opentv.ui.settings.JaskPill
import app.opentv.ui.vod.JaskPosterCard
import app.opentv.ui.vod.JaskSectionTitle
import app.opentv.ui.vod.PosterFacts
import coil.compose.AsyncImage
import kotlinx.coroutines.launch

private enum class LibraryType(val label: String) {
    FILMS("Movies"), SHOWS("TV shows"), ALL("All");

    fun allows(isMovie: Boolean) = this == ALL || (this == FILMS) == isMovie
}

private enum class ContinueSort(val label: String) { RECENT("Last watched"), NEW("New episodes first"), LEFT("Least time left") }
private enum class WatchlistSort(val label: String) { RECENT("Recently watched"), TITLE("A–Z"), NEWEST("Newest"), RATING("Rating") }
private enum class OwnedSort(val label: String) { RECENT("Recently added"), TITLE("A–Z"), YEAR("Year") }

@Composable
internal fun JaskLibrary(
    query: String,
    onPlayChannel: (Channel) -> Unit,
    onOpenMovie: (Movie) -> Unit,
    onOpenSeries: (Series) -> Unit,
    onResume: (String, String, String) -> Unit,
) {
    val vm: LibraryViewModel = viewModel()
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val activity by vm.activity.collectAsState()
    val watchlist by vm.watchlist.collectAsState()
    val serverFiles by ServerMediaLibrary.files.collectAsState()
    LaunchedEffect(Unit) { ServerMediaLibrary.refresh() }
    val downloadItems by vm.downloads.collectAsState(emptyList())
    val downloaded = remember(downloadItems) {
        downloadItems.filter { it.state == app.opentv.data.repo.DownloadRepository.State.DONE }.map { it.download }
    }
    var classic by rememberSaveable { mutableStateOf(false) }
    val gridState = rememberLazyGridState()

    if (classic) {
        BackHandler { classic = false }
        Column(Modifier.fillMaxSize().padding(LocalJaskContentPadding.current)) {
            Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 12.dp)) {
                JaskPill("‹ " + stringResource(R.string.nav_saved_simple)) { classic = false }
                Spacer(Modifier.height(18.dp))
                Text(stringResource(R.string.jask_library_classic),
                    color = Color.White, style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.Bold)
            }
            CompositionLocalProvider(LocalJaskFilterRequest provides 0) {
                LibraryScreen(onPlayChannel, onOpenMovie, onOpenSeries, onResume)
            }
        }
        return
    }

    JaskAmbientFrom(activity.continueWatching.firstOrNull()?.let { it.wideArt ?: it.poster } ?: watchlist.firstOrNull()?.poster)
    JaskLibraryContent(
        query = query,
        activity = activity,
        watchlist = watchlist,
        serverFiles = serverFiles,
        onOpenActivity = { item ->
            scope.launch {
                item.movieId?.let { vm.movieRow(it)?.let(onOpenMovie) }
                item.seriesRowId?.let { vm.seriesRow(it)?.let(onOpenSeries) }
            }
        },
        onWatched = { vm.markWatched(it) },
        onRemove = { vm.forget(it) },
        onOpenMovie = onOpenMovie,
        onOpenSeries = onOpenSeries,
        onPlayUnidentified = { file ->
            val url = ServerMediaLibrary.playUrl(file)
            if (url == null) Toast.makeText(context, "Your jaskTV server isn't reachable", Toast.LENGTH_SHORT).show()
            else onResume("server:${file.id}", url, file.displayTitle)
        },
        onOpenClassic = { classic = true },
        gridState = gridState,
        downloads = downloaded,
        onOpenDownload = { d ->
            scope.launch {
                when (val target = vm.downloadTarget(d)) {
                    is Movie -> onOpenMovie(target)
                    is Series -> onOpenSeries(target)
                    else -> Toast.makeText(context, "Open it from Downloads", Toast.LENGTH_SHORT).show()
                }
            }
        },
    )
}

/** The shelves, personal titles and unidentified files scroll together in one grid. */
@Composable
internal fun JaskLibraryContent(
    query: String,
    activity: LibraryViewModel.LibraryActivity,
    watchlist: List<LibraryViewModel.WatchItem>,
    serverFiles: List<ServerMediaLibrary.File>,
    onOpenActivity: (LibraryViewModel.Activity) -> Unit,
    onWatched: (LibraryViewModel.Activity) -> Unit,
    onRemove: (LibraryViewModel.Activity) -> Unit,
    onOpenMovie: (Movie) -> Unit,
    onOpenSeries: (Series) -> Unit,
    onPlayUnidentified: (ServerMediaLibrary.File) -> Unit,
    onOpenClassic: () -> Unit,
    gridState: LazyGridState = rememberLazyGridState(),
    downloads: List<app.opentv.data.model.Download> = emptyList(),
    onOpenDownload: (app.opentv.data.model.Download) -> Unit = {},
) {
    var resumeType by rememberSaveable { mutableStateOf(LibraryType.ALL) }
    var resumeSort by rememberSaveable { mutableStateOf(ContinueSort.RECENT) }
    var watchType by rememberSaveable { mutableStateOf(LibraryType.ALL) }
    var watchSort by rememberSaveable { mutableStateOf(WatchlistSort.RECENT) }
    var ownedType by rememberSaveable { mutableStateOf(LibraryType.ALL) }
    var ownedSort by rememberSaveable { mutableStateOf(OwnedSort.RECENT) }
    var history by rememberSaveable { mutableStateOf(false) }

    BackHandler(ownedType != LibraryType.ALL) { ownedType = LibraryType.ALL }
    JaskPageTopEffect(gridState) { gridState.animateScrollToItem(0) }

    val needle = query.trim()
    val searching = needle.isNotEmpty()
    fun matches(text: String) = text.contains(needle, ignoreCase = true)
    val resume = remember(activity.continueWatching, needle, resumeType, resumeSort) {
        val entries = activity.continueWatching.filter { resumeType.allows(it.isMovie) && matches(it.searchText) }
        when (resumeSort) {
            ContinueSort.RECENT -> entries
            ContinueSort.NEW -> entries.sortedByDescending { it.newEpisode }
            ContinueSort.LEFT -> entries.sortedBy { it.remainingMinutes ?: Int.MAX_VALUE }
        }
    }
    val saved = remember(watchlist, needle, watchType, watchSort) {
        val entries = watchlist.filter { watchType.allows(it.movie != null) && matches(it.title) }
        when (watchSort) {
            WatchlistSort.RECENT -> entries.sortedWith(compareByDescending<LibraryViewModel.WatchItem> { it.activity?.updatedAt ?: 0L }.thenBy { it.title.lowercase() })
            WatchlistSort.TITLE -> entries.sortedBy { it.title.lowercase() }
            WatchlistSort.NEWEST -> entries.sortedWith(compareByDescending<LibraryViewModel.WatchItem> { it.year ?: Int.MIN_VALUE }
                .thenBy { it.title.lowercase() })
            WatchlistSort.RATING -> entries.sortedWith(compareByDescending<LibraryViewModel.WatchItem> { it.rating ?: 0.0 }
                .thenBy { it.title.lowercase() })
        }
    }
    val watched = remember(activity.watched, needle) { activity.watched.filter { matches(it.searchText) } }
    val titles = remember(serverFiles) {
        val identified = serverFiles.filter(ServerMediaLibrary.File::identified)
        ServerMediaLibrary.titles(identified, movie = true) + ServerMediaLibrary.titles(identified, movie = false)
    }
    val owned = remember(titles, needle, ownedType, ownedSort) {
        val entries = titles.filter { ownedType.allows(it.isMovie) && matches(it.title) }
        when (ownedSort) {
            OwnedSort.RECENT -> entries.sortedByDescending { it.added }
            OwnedSort.TITLE -> entries.sortedBy { it.title.lowercase() }
            OwnedSort.YEAR -> entries.sortedWith(compareByDescending<ServerMediaLibrary.Title> { it.year ?: Int.MIN_VALUE }
                .thenBy { it.title.lowercase() })
        }
    }
    val unidentified = remember(serverFiles, needle, ownedType, ownedSort) {
        val entries = ServerMediaLibrary.unmatched(serverFiles).filter {
            ownedType.allows(it.isMovie) && (matches(it.displayFilename) || matches(it.displayTitle))
        }
        when (ownedSort) {
            OwnedSort.RECENT -> entries
            OwnedSort.TITLE -> entries.sortedBy { it.displayFilename.lowercase() }
            OwnedSort.YEAR -> entries.sortedWith(compareByDescending<ServerMediaLibrary.File> { it.guess_year ?: Int.MIN_VALUE }
                .thenBy { it.displayFilename.lowercase() })
        }
    }
    val layout = LocalLayoutClass.current
    val width = LocalConfiguration.current.screenWidthDp
    val columns = when (layout) {
        LayoutClass.PHONE -> 3
        LayoutClass.TABLET -> if (width >= 1000) 6 else 5
        LayoutClass.TV -> if (width >= 1100) 7 else 6
    }
    val padding = LocalJaskContentPadding.current
    val side = if (layout == LayoutClass.PHONE) 16.dp else 28.dp

    LazyVerticalGrid(
        columns = GridCells.Fixed(columns),
        state = gridState,
        modifier = Modifier.fillMaxSize().jaskWheelScroll(gridState),
        contentPadding = PaddingValues(start = side, end = side,
            top = padding.calculateTopPadding() + 6.dp, bottom = padding.calculateBottomPadding() + 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item(key = "title", span = { GridItemSpan(maxLineSpan) }) {
            Text(stringResource(R.string.nav_saved_simple), color = Color.White, style = MaterialTheme.typography.headlineMedium,
                fontWeight = FontWeight.Bold)
        }
        if (activity.continueWatching.isNotEmpty() && (!searching || resume.isNotEmpty())) {
            item(key = "continue", span = { GridItemSpan(maxLineSpan) }) {
                val title = stringResource(R.string.vod_continue_watching)
                val options = shelfOptions(resumeType, { resumeType = it }, ContinueSort.entries.map { it.label }, resumeSort.ordinal) {
                    resumeSort = ContinueSort.entries[it]
                }
                LibraryShelf(title, resume, { it.mediaKey }, if (layout == LayoutClass.PHONE) 172.dp else 202.dp,
                    options, entryShelf = true) { item ->
                    ContinueCard(item, onOpen = { onOpenActivity(item) }, onWatched = { onWatched(item) }, onRemove = { onRemove(item) })
                }
            }
        }
        if (watchlist.isNotEmpty() && (!searching || saved.isNotEmpty())) {
            item(key = "watchlist", span = { GridItemSpan(maxLineSpan) }) {
                val title = stringResource(R.string.jask_watchlist)
                val options = shelfOptions(watchType, { watchType = it }, WatchlistSort.entries.map { it.label }, watchSort.ordinal) {
                    watchSort = WatchlistSort.entries[it]
                }
                LibraryShelf(title, saved, { it.key }, if (layout == LayoutClass.TABLET) 106.dp else 92.dp,
                    options, entryShelf = resume.isEmpty()) { entry ->
                    val viewing = entry.activity
                    Column {
                        JaskPosterCard(entry.title, entry.poster, entry.facts, subtitle = viewing?.episodeCode ?: entry.year?.toString().orEmpty(),
                            focusKey = "watchlist:${entry.key}") {
                            entry.movie?.let(onOpenMovie)
                            entry.series?.let(onOpenSeries)
                        }
                        if (viewing != null && !viewing.completed && viewing.progress > 0f) {
                            Box(Modifier.fillMaxWidth().height(3.dp).background(Color.White.copy(alpha = .24f))) {
                                Box(Modifier.fillMaxHeight().fillMaxWidth(viewing.progress.coerceIn(0f, 1f)).background(Color.White))
                            }
                        }
                        val status = when {
                            viewing == null -> "Not started"
                            viewing.completed -> if (entry.movie != null) "Watched" else "Caught up"
                            viewing.upNext -> "Up next"
                            viewing.remainingMinutes != null -> "${viewing.remainingMinutes}m left"
                            else -> "In progress"
                        }
                        Text(status, color = Color(0xFFD8D8D8), style = MaterialTheme.typography.labelSmall,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
        }

        // Downloaded to this device: films as they are, a show once with how many episodes are saved.
        val local = downloads.filter { matches(it.seriesTitle ?: it.title) }
            .groupBy { if (it.kind == "EPISODE") "show:" + (it.seriesTitle ?: it.title) else it.mediaKey }.values.toList()
        if (local.isNotEmpty()) {
            item(key = "downloaded", span = { GridItemSpan(maxLineSpan) }) {
                LibraryShelf("Downloaded", local, { it.first().mediaKey }, if (layout == LayoutClass.TABLET) 106.dp else 92.dp,
                    emptyList(), entryShelf = resume.isEmpty() && saved.isEmpty()) { group ->
                    val d = group.first()
                    val show = d.kind == "EPISODE"
                    JaskPosterCard(if (show) d.seriesTitle ?: d.title else d.title, d.posterUrl, PosterFacts(),
                        subtitle = if (show) "${group.size} episode" + (if (group.size == 1) "" else "s") else "",
                        focusKey = "downloaded:${d.mediaKey}") { onOpenDownload(d) }
                }
            }
        }

        item(key = "owned-controls", span = { GridItemSpan(maxLineSpan) }) {
            LibraryControls(ownedType, { ownedType = it }, ownedSort, { ownedSort = it }, entry = resume.isEmpty() && saved.isEmpty())
        }
        if (owned.isEmpty() && unidentified.isEmpty()) {
            item(key = "owned-empty", span = { GridItemSpan(maxLineSpan) }) {
                val message = when {
                    searching -> stringResource(R.string.jask_no_matches, needle)
                    serverFiles.isEmpty() -> "Add folders on your jaskTV server to see them here."
                    ownedType == LibraryType.FILMS -> "No films in your library."
                    ownedType == LibraryType.SHOWS -> "No shows in your library."
                    else -> "No identified films or shows."
                }
                Text(message, color = Color(0xFFBDBDBD), style = MaterialTheme.typography.bodyMedium)
            }
        }
        items(owned, key = { if (it.isMovie) "film:${it.key}" else "show:${it.key}" }) { entry ->
            JaskPosterCard(entry.title, entry.poster, PosterFacts(), subtitle = ownedSubtitle(entry),
                focusKey = if (entry.isMovie) "owned-film:${entry.key}" else "owned-show:${entry.key}") {
                if (entry.isMovie) ServerMediaLibrary.movie(entry)?.let(onOpenMovie)
                else ServerMediaLibrary.series(entry)?.let(onOpenSeries)
            }
        }

        if (unidentified.isNotEmpty()) {
            item(key = "unidentified-title", span = { GridItemSpan(maxLineSpan) }) {
                Box(Modifier.padding(top = 8.dp)) { JaskSectionTitle("Not identified") }
            }
            items(unidentified, key = { "unidentified:${it.id}" }, span = { GridItemSpan(maxLineSpan) }) { file ->
                UnidentifiedFileRow(file) { onPlayUnidentified(file) }
            }
        }

        if (watched.isNotEmpty()) {
            item(key = "history-title", span = { GridItemSpan(maxLineSpan) }) {
                Row(Modifier.jaskFocusLift(1.02f).fillMaxWidth().clip(RoundedCornerShape(8.dp))
                    .clickable { history = !history }.padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text("Watched history", style = MaterialTheme.typography.titleSmall, color = Color(0xFFD0D0D0), modifier = Modifier.weight(1f))
                    Text(if (history) "Hide" else "${watched.size} ›", style = MaterialTheme.typography.labelLarge, color = Color(0xFFB8B8B8))
                }
            }
            if (history || searching) items(watched.take(24), key = { "history:${it.mediaKey}" }) { item ->
                JaskPosterCard(item.title, item.poster ?: item.wideArt, PosterFacts(extra = listOfNotNull(item.episodeCode, "✓")),
                    focusKey = "watched:${item.mediaKey}") { onOpenActivity(item) }
            }
        }
        item(key = "classic", span = { GridItemSpan(maxLineSpan) }) {
            TextButton(onClick = onOpenClassic, modifier = Modifier.jaskFocusRing()) {
                Text(stringResource(R.string.jask_library_classic), color = Color(0xFFB8B8B8))
            }
        }
    }
}

private fun shelfOptions(type: LibraryType, onType: (LibraryType) -> Unit, sorts: List<String>, sort: Int,
    onSort: (Int) -> Unit): List<JaskMenuItem> = buildList {
    LibraryType.entries.forEach { value -> add(JaskMenuItem(value.label, checked = value == type) { onType(value) }) }
    sorts.forEachIndexed { index, label ->
        add(JaskMenuItem(label, checked = index == sort, divider = index == 0) { onSort(index) })
    }
}

@Composable
private fun <T> LibraryShelf(title: String, entries: List<T>, entryKey: (T) -> String, cardWidth: Dp, options: List<JaskMenuItem>,
    entryShelf: Boolean, card: @Composable (T) -> Unit) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
            JaskSectionTitle(title)
            var showOptions by remember { mutableStateOf(false) }
            if (options.isNotEmpty()) Box {
                JaskGlassCircle(Icons.Filled.Tune, "$title options", size = 34.dp) { showOptions = true }
                JaskMenu(showOptions, { showOptions = false }, options)
            }
        }
        if (entries.isEmpty()) {
            Text("No titles in this view.", color = Color(0xFFBDBDBD), style = MaterialTheme.typography.bodySmall)
        } else {
            val state = rememberLazyListState()
            val focus = rememberJaskShelfFocus(state)
            LazyRow(Modifier.fillMaxWidth().jaskShelf(focus), state = state,
                contentPadding = PaddingValues(horizontal = 4.dp, vertical = 6.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                itemsIndexed(entries, key = { _, entry -> entryKey(entry) }) { index, entry ->
                    val entryFocus = if (entryShelf && index == 0) Modifier.jaskFocusEntry() else Modifier
                    Box(Modifier.width(cardWidth).then(entryFocus).jaskShelfItem(focus, index)) { card(entry) }
                }
            }
        }
    }
}

@Composable
private fun LibraryControls(type: LibraryType, onType: (LibraryType) -> Unit, sort: OwnedSort, onSort: (OwnedSort) -> Unit, entry: Boolean) {
    Column(Modifier.fillMaxWidth().padding(top = 2.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        JaskSectionTitle("Your library")
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
            val pill = RoundedCornerShape(50)
            JaskGlassSurface(Modifier.height(40.dp), pill) {
                Row(Modifier.fillMaxHeight().padding(3.dp).selectableGroup(), verticalAlignment = Alignment.CenterVertically) {
                    LibraryType.entries.forEach { value ->
                        val selected = value == type
                        val entryFocus = if (entry && selected) Modifier.jaskFocusEntry() else Modifier
                        Box(Modifier.fillMaxHeight().then(entryFocus).jaskFocusLift(1.05f, key = "library-type:${value.name}").clip(pill)
                            .background(if (selected) Color.White.copy(alpha = .20f) else Color.Transparent)
                            .selectable(selected = selected, role = Role.Tab, onClick = { onType(value) }).padding(horizontal = 12.dp),
                            contentAlignment = Alignment.Center) {
                            Text(value.label, color = if (selected) Color.White else Color(0xFFC8C8C8),
                                style = MaterialTheme.typography.labelLarge, fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                                maxLines = 1)
                        }
                    }
                }
            }
            Spacer(Modifier.width(8.dp))
            var showSort by remember { mutableStateOf(false) }
            Box {
                JaskGlassSurface(Modifier.height(40.dp).jaskFocusLift(1.04f, key = "library-sort"), pill) {
                    Row(Modifier.fillMaxHeight().clickable { showSort = true }.padding(horizontal = 12.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        Icon(Icons.AutoMirrored.Filled.Sort, "Sort", Modifier.size(16.dp), tint = Color.White)
                        Text(sort.label, color = Color.White, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge)
                    }
                }
                JaskMenu(showSort, { showSort = false }, OwnedSort.entries.map { value ->
                    JaskMenuItem(value.label, checked = value == sort) { onSort(value) }
                })
            }
        }
    }
}

private fun ownedSubtitle(title: ServerMediaLibrary.Title): String {
    val episodes = if (title.isMovie) null else title.files.mapNotNull { file ->
        val season = file.season ?: return@mapNotNull null
        val episode = file.episode ?: return@mapNotNull null
        season to episode
    }.distinct().size
    return listOfNotNull(title.year?.toString(), episodes?.let { if (it == 1) "1 episode" else "$it episodes" }).joinToString(" · ")
}

@Composable
private fun UnidentifiedFileRow(file: ServerMediaLibrary.File, onPlay: () -> Unit) {
    val context = LocalContext.current
    Row(Modifier.fillMaxWidth().jaskFocusLift(1.02f, key = "library-file:${file.id}")
        .clip(RoundedCornerShape(10.dp)).background(Color.White.copy(alpha = .06f)).clickable(onClick = onPlay)
        .heightIn(min = 44.dp).padding(horizontal = 10.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Filled.PlayArrow, "Play", Modifier.size(20.dp), tint = Color.White)
        Text(file.displayFilename, modifier = Modifier.weight(1f), color = Color(0xFFF6F3EF),
            style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
        if (file.size > 0) Text(Formatter.formatShortFileSize(context, file.size), color = Color(0xFFBDBDBD),
            style = MaterialTheme.typography.labelMedium, maxLines = 1)
    }
}

/** The landscape Continue watching card. Hold opens the watched and remove actions. */
@Composable
internal fun ContinueCard(item: LibraryViewModel.Activity, onOpen: () -> Unit, onWatched: () -> Unit, onRemove: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val removeLabel = stringResource(R.string.jask_remove_from_continue)
    val shape = RoundedCornerShape(10.dp)
    Box(Modifier.fillMaxWidth().jaskFocusLift(1.04f, key = "continue:${item.mediaKey}")
        .aspectRatio(16f / 9f).clip(shape).background(Color(0xFF282522))
        .combinedClickable(onClick = onOpen, onLongClick = { menu = true })) {
        AsyncImage(item.wideArt ?: item.poster, null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
        Box(Modifier.matchParentSize().background(Brush.verticalGradient(0.2f to Color.Transparent, 1f to Color.Black.copy(alpha = .94f))))
        val remaining = item.remainingMinutes?.let { if (it >= 60) "${it / 60}h ${it % 60}m left" else "${it}m left" }
        val status = when {
            item.newEpisode -> "New episode"
            item.upNext -> "Up next"
            else -> remaining
        }
        Column(Modifier.align(Alignment.BottomStart).padding(start = 10.dp, end = 10.dp, bottom = 9.dp)) {
            Text(item.title, color = Color.White, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            val subtitle = listOfNotNull(item.episodeCode, item.episodeName, status).joinToString(" · ")
            if (subtitle.isNotEmpty()) Text(subtitle, color = Color(0xFFD8D8D8), style = MaterialTheme.typography.labelSmall,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        if (item.progress > 0f) {
            Box(Modifier.align(Alignment.BottomStart).fillMaxWidth().height(3.dp).background(Color.White.copy(alpha = .24f))) {
                Box(Modifier.fillMaxHeight().fillMaxWidth(item.progress.coerceIn(0f, 1f)).background(Color.White))
            }
        }
        JaskMenu(menu, { menu = false }, listOf(
            JaskMenuItem("Mark as watched", onClick = onWatched),
            JaskMenuItem(removeLabel, onClick = onRemove),
        ))
    }
}
