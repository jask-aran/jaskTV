package app.opentv.ui.vod

import android.widget.Toast
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.opentv.account.ServerMediaLibrary
import app.opentv.core.ServiceLocator
import app.opentv.data.model.Movie
import app.opentv.data.model.Series
import app.opentv.data.repo.DownloadRepository
import app.opentv.ui.SharedBrowse
import app.opentv.ui.SharedBrowseBar
import app.opentv.ui.SharedBrowseEmpty
import app.opentv.ui.SharedGenreMenu
import app.opentv.ui.SharedHave
import app.opentv.ui.SharedSort
import app.opentv.ui.SharedSortable
import app.opentv.ui.sortedFor
import kotlinx.coroutines.launch

/** One poster in a filtered Movies or Shows grid: a title on your server or one downloaded to this device. */
internal data class BrowseEntry(val key: String, val title: String, val poster: String?, val badge: String,
    val genres: List<String> = emptyList(), val open: suspend () -> Unit)

/**
 * The browse filter for the Movies and Shows tabs (`SharedBrowseBar`): All keeps the tab's home; On your
 * server and Downloaded swap it for a sorted grid of just those titles.
 */
internal class BrowseFilter(
    val browse: SharedBrowse,
    private val counts: Map<SharedHave, Int?>,
    entries: List<BrowseEntry>,
    private val onChange: (SharedBrowse) -> Unit,
    private val openEntry: (BrowseEntry) -> Unit,
    /** A genre picked from the menu (null: all), and its setter; the menu lists the genres [entries] have, commonest first. */
    private val genre: String? = null,
    private val onGenre: (String?) -> Unit = {},
) {
    val active get() = browse.active
    private val genres = entries.flatMap { it.genres }.groupingBy { it }.eachCount().entries.sortedByDescending { it.value }.map { it.key }
    private val shown = entries.filter { genre == null || genre in it.genres }

    fun bar(scope: LazyGridScope) = scope.item(key = "browse-bar", span = { GridItemSpan(maxLineSpan) }) {
        SharedBrowseBar(browse, counts, onChange, Modifier.padding(top = 4.dp, bottom = 2.dp)) {
            SharedGenreMenu(genres, genre, onGenre)
        }
    }

    fun grid(scope: LazyGridScope) = with(scope) {
        if (shown.isEmpty()) item(key = "browse-empty", span = { GridItemSpan(maxLineSpan) }) {
            SharedBrowseEmpty(when {
                genre != null -> "Nothing in $genre here."
                browse.have == SharedHave.SERVER -> "Nothing on your jaskTV server here yet."
                else -> "Nothing downloaded to this device yet."
            })
        }
        items(shown, key = { "browse-${it.key}" }) { e ->
            // "Yours" / "Downloaded" would repeat the chip on every poster; a count ("3 downloaded") still says something.
            JaskPosterCard(e.title, e.poster, PosterFacts(extra = listOfNotNull(e.badge.takeUnless { it == "Yours" || it == "Downloaded" }))) { openEntry(e) }
        }
    }
}

@Composable
internal fun rememberBrowseFilter(movies: Boolean, serverTitles: List<ServerMediaLibrary.Title>,
    onOpenMovie: (Movie) -> Unit, onOpenSeries: (Series) -> Unit): BrowseFilter {
    val context = LocalContext.current
    val graph = remember { ServiceLocator.get(context) }
    val scope = rememberCoroutineScope()
    var have by rememberSaveable(movies) { mutableStateOf(SharedHave.ALL) }
    var sort by rememberSaveable(movies) { mutableStateOf(SharedSort.ADDED) }
    var genre by rememberSaveable(movies) { mutableStateOf<String?>(null) }
    val downloads by remember { graph.downloadRepository.observe() }.collectAsState(emptyList())
    val done = remember(downloads) { downloads.filter { it.state == DownloadRepository.State.DONE }.map { it.download } }

    val server = remember(serverTitles) {
        serverTitles.map { t ->
            SharedSortable(BrowseEntry(t.key, t.title, t.poster, "Yours", t.genres) {
                if (t.isMovie) ServerMediaLibrary.movie(t)?.let(onOpenMovie) else ServerMediaLibrary.series(t)?.let(onOpenSeries)
            }, t.title, t.year, t.rating, t.added)
        }
    }
    val local = remember(done, movies) {
        val db = graph.database
        if (movies) done.filter { it.kind == "MOVIE" }.map { d ->
            SharedSortable(BrowseEntry(d.mediaKey, d.title, d.posterUrl, "Downloaded") {
                d.mediaKey.removePrefix("movie:").toLongOrNull()?.let { db.movies().byId(it) }?.let(onOpenMovie)
            }, d.title, null, null, d.createdMillis)
        } else done.filter { it.kind == "EPISODE" }.groupBy { it.seriesTitle ?: it.title }.map { (show, eps) ->
            val newest = eps.maxBy { it.createdMillis }
            SharedSortable(BrowseEntry("show:$show", show, newest.posterUrl, "${eps.size} downloaded") {
                eps.firstNotNullOfOrNull { e ->
                    e.mediaKey.removePrefix("ep:").toLongOrNull()?.let { db.episodes().byId(it) }
                        ?.let { ep -> db.series().byProviderId(ep.sourceId, ep.seriesId) }
                }?.let(onOpenSeries)
            }, show, null, null, newest.createdMillis)
        }
    }
    val browse = SharedBrowse(have, sort)
    val entries = when (have) {
        SharedHave.SERVER -> server.sortedFor(sort)
        SharedHave.DOWNLOADED -> local.sortedFor(sort)
        SharedHave.ALL -> emptyList()
    }
    return BrowseFilter(browse, mapOf(SharedHave.SERVER to server.size, SharedHave.DOWNLOADED to local.size), entries,
        onChange = { if (it.have != have) genre = null; have = it.have; sort = it.sort },
        genre = genre, onGenre = { genre = it },
        openEntry = { e ->
            scope.launch {
                runCatching { e.open() }.onFailure {
                    Toast.makeText(context, "Couldn't open ${e.title}", Toast.LENGTH_SHORT).show()
                }
            }
        })
}
