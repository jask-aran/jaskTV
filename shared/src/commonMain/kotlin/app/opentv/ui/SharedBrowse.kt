/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

/** Where a title must be for the browse filter: anywhere, on your jaskTV server, or downloaded to this device. */
enum class SharedHave(val label: String) { ALL("All"), SERVER("On your server"), DOWNLOADED("Downloaded") }

enum class SharedSort(val label: String) { ADDED("Recently added"), TITLE("A–Z"), YEAR("Newest"), RATING("Top rated") }

/** The browse filter on Movies and Shows. With [have] ALL the tab shows its usual home; otherwise a sorted grid. */
data class SharedBrowse(val have: SharedHave = SharedHave.ALL, val sort: SharedSort = SharedSort.ADDED) {
    val active get() = have != SharedHave.ALL
}

/** Something a browse grid can sort: each platform maps its own titles to this. */
data class SharedSortable<T>(val item: T, val title: String, val year: Int?, val rating: Double?, val added: Long)

fun <T> List<SharedSortable<T>>.sortedFor(sort: SharedSort): List<T> = when (sort) {
    SharedSort.ADDED -> sortedByDescending { it.added }
    SharedSort.TITLE -> sortedBy { it.title.lowercase() }
    SharedSort.YEAR -> sortedWith(compareByDescending<SharedSortable<T>> { it.year ?: Int.MIN_VALUE }.thenBy { it.title.lowercase() })
    SharedSort.RATING -> sortedWith(compareByDescending<SharedSortable<T>> { it.rating ?: 0.0 }.thenBy { it.title.lowercase() })
}.map { it.item }

/**
 * The filter chips: All, On your server and Downloaded, each with its count, then Sort (shown once a
 * filter is on). A count of null hides that chip (the platform has no such place, e.g. desktop downloads).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SharedBrowseBar(browse: SharedBrowse, counts: Map<SharedHave, Int?>, onChange: (SharedBrowse) -> Unit, modifier: Modifier = Modifier,
    extra: @Composable () -> Unit = {}) {
    // Only places that hold something: a chip reading "Downloaded 0" is noise. With neither, there's no bar.
    if (!browse.active && counts.values.none { (it ?: 0) > 0 }) return
    // Wraps (a phone puts Sort and Genre on a second line) rather than scrolling them out of sight.
    FlowRow(modifier.fillMaxWidth().padding(vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SharedHave.entries.forEach { have ->
            val count = if (have == SharedHave.ALL) null else counts[have] ?: return@forEach
            if (count == 0 && browse.have != have) return@forEach
            // With a filter on, its chip is where the remote lands coming down from the header.
            val entry = if (browse.active && browse.have == have) Modifier.jaskFocusEntry() else Modifier
            SharedChip(if (count == null) have.label else "${have.label}  $count", browse.have == have, modifier = entry) {
                onChange(browse.copy(have = have))
            }
        }
        if (browse.active) SharedSortMenu(browse.sort) { onChange(browse.copy(sort = it)) }
        if (browse.active) extra()
    }
}

/** A genre chip: "All genres" or the one picked, with a menu of [genres]. */
@Composable
fun SharedGenreMenu(genres: List<String>, selected: String?, onSelect: (String?) -> Unit) {
    if (genres.isEmpty()) return
    var open by remember { mutableStateOf(false) }
    Box {
        SharedChip(selected ?: "All genres", selected = selected != null, dropdown = true) { open = true }
        DropdownMenu(open, onDismissRequest = { open = false }) {
            (listOf<String?>(null) + genres).forEach { g ->
                DropdownMenuItem(text = { Text(g ?: "All genres", fontWeight = if (g == selected) FontWeight.SemiBold else FontWeight.Normal) },
                    onClick = { open = false; onSelect(g) })
            }
        }
    }
}

/** The Sort chip and its menu. */
@Composable
fun SharedSortMenu(sort: SharedSort, onSort: (SharedSort) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        SharedChip(sort.label, selected = false, dropdown = true) { open = true }
        DropdownMenu(open, onDismissRequest = { open = false }) {
            SharedSort.entries.forEach { s ->
                DropdownMenuItem(text = { Text(s.label, fontWeight = if (s == sort) FontWeight.SemiBold else FontWeight.Normal) },
                    onClick = { open = false; onSort(s) })
            }
        }
    }
}

@Composable
fun SharedChip(label: String, selected: Boolean, dropdown: Boolean = false, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val shape = RoundedCornerShape(50)
    // 38dp: a comfortable finger and mouse target. jaskFocusRing: the TV's d-pad ring.
    Row(modifier.jaskFocusRing().height(38.dp).clip(shape)
        .background(if (selected) Color.White else Color(0xCC1A1A1A))
        .border(1.dp, if (selected) Color.Transparent else Color.White.copy(alpha = .16f), shape)
        .clickable(onClick = onClick).padding(start = 16.dp, end = if (dropdown) 10.dp else 16.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Text(label, color = if (selected) Color.Black else Color(0xFFEDEDED), style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.SemiBold, maxLines = 1)
        if (dropdown) Icon(Icons.Filled.ArrowDropDown, null, tint = if (selected) Color.Black else Color(0xFFEDEDED), modifier = Modifier.size(18.dp))
    }
}

/** A plain line for an empty filter. */
@Composable
fun SharedBrowseEmpty(text: String) {
    Text(text, color = Color(0xFFA9A49F), style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(vertical = 24.dp))
}
