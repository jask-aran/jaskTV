package app.opentv.shots

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import app.opentv.ui.vod.JaskPosterCard
import app.opentv.ui.vod.JaskTheme
import app.opentv.ui.vod.PosterFacts

/** Poster cards with every mark (rank, quality, score, status, on-sources), the reference the desktop clients copy. */
@Composable
internal fun PosterMarksPrototype() {
    JaskTheme {
        Box(Modifier.fillMaxSize().background(Color(0xFF0B0B0C)).padding(24.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                listOf(
                    PosterFacts(rank = 7, rating = 8.3, quality = 400),
                    PosterFacts(rank = 8, rating = 6.0, quality = 400, status = "Ended"),
                    PosterFacts(rank = 12, rating = 6.6, quality = 200),
                    PosterFacts(rating = 7.5, noSource = true),
                ).forEachIndexed { i, f ->
                    Box(Modifier.width(150.dp)) { JaskPosterCard("Title ${i + 1}", null, f) {} }
                }
            }
        }
    }
}
