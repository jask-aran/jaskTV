package app.opentv.catalogue

import kotlin.math.roundToInt

/** Current catalogue entries and their saved matching decisions. A rejected decision is still checked. */
data class MatchingCounts(val total: Int, val checked: Int, val matched: Int) {
    val pending: Int get() = (total - checked).coerceAtLeast(0)
    val withoutMatch: Int get() = (checked - matched).coerceAtLeast(0)
    val progress: Float? get() = if (total > 0) (checked.toFloat() / total).coerceIn(0f, 1f) else null
    val matchRate: Int? get() = if (checked > 0) (100.0 * matched / checked).roundToInt() else null
}
