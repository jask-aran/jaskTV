package app.opentv.ui

import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.dp

/** Wide heroes: how far the art carries on under the content below, and how far it starts below the top. */
val HeroOverlap = 210.dp
val HeroShift = 44.dp

/**
 * Reports a height [overlap] shorter than the content measures, so the content draws on under the
 * next items of a list (which are drawn later, on top). Touches only reach the reported part.
 */
fun Modifier.heroOverhang(overlap: androidx.compose.ui.unit.Dp) = this.then(Modifier.layout { measurable, constraints ->
    val extra = overlap.roundToPx()
    val placeable = measurable.measure(constraints.copy(maxHeight = androidx.compose.ui.unit.Constraints.Infinity))
    layout(placeable.width, (placeable.height - extra).coerceAtLeast(0)) { placeable.place(0, 0) }
})

/**
 * Wide hero scrims over art that starts [shiftPx] down: a dark band above the art under the header,
 * a left scrim behind the text, a little darkening for the title near [heroPx], then [ink] (the
 * page's colour) only in the part under the next row.
 */
fun androidx.compose.ui.graphics.drawscope.DrawScope.heroScrims(heroPx: Float, shiftPx: Float, ink: Color) {
    drawRect(Color(0xFF0C0B0A), size = androidx.compose.ui.geometry.Size(size.width, shiftPx + 1f))
    drawRect(Brush.verticalGradient(0f to Color(0xFF0C0B0A), 0.35f to Color.Black.copy(alpha = 0.45f), 1f to Color.Transparent,
        startY = shiftPx, endY = shiftPx + heroPx * 0.35f))
    drawRect(Brush.horizontalGradient(0f to Color.Black.copy(alpha = 0.6f), 0.45f to Color.Black.copy(alpha = 0.15f), 0.7f to Color.Transparent))
    val start = heroPx * 0.55f
    val f = ((heroPx - start) / (size.height - start)).coerceIn(0.01f, 0.99f)
    drawRect(Brush.verticalGradient(0f to Color.Transparent, f to Color.Black.copy(alpha = 0.22f), 1f to ink.copy(alpha = 0.55f),
        startY = start, endY = size.height))
}

