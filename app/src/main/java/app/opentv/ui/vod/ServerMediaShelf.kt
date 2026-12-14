package app.opentv.ui.vod

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.opentv.account.ServerMediaLibrary
import app.opentv.data.model.Movie
import app.opentv.data.model.Series
import app.opentv.ui.jaskShelf
import app.opentv.ui.jaskShelfItem
import app.opentv.ui.rememberJaskShelfFocus

/** A poster shelf inside the Movies or Shows home, driven by the same owned titles as Library. */
internal fun LazyGridScope.serverMediaShelf(
    titles: List<ServerMediaLibrary.Title>,
    columns: Int,
    onOpenMovie: (Movie) -> Unit,
    onOpenSeries: (Series) -> Unit,
) {
    if (titles.isEmpty()) return
    item(key = "server-library-heading", span = { GridItemSpan(maxLineSpan) }) {
        Column(Modifier.fillMaxWidth().padding(top = if (columns <= 3) 14.dp else 10.dp, bottom = 6.dp)) {
            Text("Your library", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                color = androidx.compose.ui.graphics.Color(0xFFF4F4F4))
            val state = rememberLazyListState()
            val focus = rememberJaskShelfFocus(state)
            LazyRow(
                Modifier.fillMaxWidth().jaskShelf(focus), state = state,
                contentPadding = PaddingValues(end = 16.dp), horizontalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                itemsIndexed(titles, key = { _, title -> "server-${title.key}" }) { index, title ->
                    androidx.compose.foundation.layout.Box(Modifier.width(158.dp).jaskShelfItem(focus, index)) {
                        JaskPosterCard(title.title, title.poster, PosterFacts(extra = listOf("Yours"))) {
                            if (title.isMovie) ServerMediaLibrary.movie(title)?.let(onOpenMovie)
                            else ServerMediaLibrary.series(title)?.let(onOpenSeries)
                        }
                    }
                }
            }
        }
    }
}
