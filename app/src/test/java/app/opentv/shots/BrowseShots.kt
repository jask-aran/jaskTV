package app.opentv.shots

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.opentv.ui.JaskChromeFrame
import app.opentv.ui.JaskDestination
import app.opentv.ui.LayoutClass
import app.opentv.ui.LocalJaskContentPadding
import app.opentv.ui.LocalLayoutClass
import app.opentv.ui.SharedBrowse
import app.opentv.ui.SharedHave
import app.opentv.ui.SharedSort
import app.opentv.ui.vod.BrowseEntry
import app.opentv.ui.vod.BrowseFilter
import app.opentv.ui.vod.JaskTheme

/** The Movies tab's browse filter (BrowseFilter) with sample titles on the server: [have] picked, [genre] or all. */
@Composable
internal fun BrowseFilterPrototype(have: SharedHave, genre: String? = null) {
    val context = LocalContext.current
    val art = remember(context) { FixtureArt(context.cacheDir) }
    val titles = listOf(
        "Arrival" to listOf("Drama", "Science Fiction"), "Dune" to listOf("Science Fiction", "Adventure"),
        "Pulp Fiction" to listOf("Thriller", "Crime"), "Room" to listOf("Drama"), "Rush" to listOf("Drama", "Action"),
        "Superbad" to listOf("Comedy"), "Star Wars" to listOf("Adventure", "Action", "Science Fiction"),
        "The Fabelmans" to listOf("Drama"), "Uncut Gems" to listOf("Thriller", "Crime"), "Vice" to listOf("Comedy", "Drama"),
        "Schindler's List" to listOf("Drama", "History"), "The Dark Knight" to listOf("Action", "Crime"),
    )
    val entries = titles.map { (t, g) -> BrowseEntry(t, t, art.poster(t), "Yours", g) {} }
    val filter = BrowseFilter(SharedBrowse(have, SharedSort.ADDED), mapOf(SharedHave.SERVER to entries.size, SharedHave.DOWNLOADED to 3),
        entries, onChange = {}, openEntry = {}, genre = genre)
    JaskTheme {
        JaskChromeFrame(JaskDestination.MOVIES, {}, "", {}, {}, emptyList()) {
            val columns = when (LocalLayoutClass.current) { LayoutClass.PHONE -> 3; LayoutClass.TABLET -> 6; LayoutClass.TV -> 7 }
            val padding = LocalJaskContentPadding.current
            LazyVerticalGrid(GridCells.Fixed(columns), Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = padding.calculateTopPadding() + 8.dp, bottom = padding.calculateBottomPadding() + 8.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                filter.bar(this)
                if (filter.active) filter.grid(this)
                else item(span = { GridItemSpan(maxLineSpan) }) { Spacer(Modifier.height(1.dp)) }
            }
        }
    }
}
