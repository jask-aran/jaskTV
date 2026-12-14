/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.*
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/** The phone's chrome glass (JaskGlassSurface's fallback look): dark translucent fill, top-lit sheen, specular rim. */
private val GlassFill = Color(0xD92A2A2A)
private val GlassSheen = Brush.verticalGradient(listOf(Color.White.copy(alpha = .14f), Color.Black.copy(alpha = .28f)))
private val GlassRim = Brush.verticalGradient(listOf(Color.White.copy(alpha = .38f), Color.White.copy(alpha = .06f), Color.White.copy(alpha = .12f)))

fun Modifier.desktopGlass(shape: Shape = RoundedCornerShape(50)): Modifier =
    clip(shape).background(GlassFill).background(GlassSheen).border(1.dp, GlassRim, shape)

/** Space the floating header takes at the top of every page. */
val HeaderSpace: Dp = 84.dp

/** A glass circle button with a hover lift, like the phone's JaskGlassCircle. */
@Composable
fun GlassCircle(icon: ImageVector, label: String, size: Dp = 46.dp, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    Box(Modifier.size(size).desktopGlass(CircleShape).background(if (hovered) Color.White.copy(alpha = .12f) else Color.Transparent)
        .hoverable(interaction).pointerHoverIcon(PointerIcon.Hand).clickable(onClick = onClick), contentAlignment = Alignment.Center) {
        Icon(icon, label, tint = Color(0xFFF2F2F2), modifier = Modifier.size(size * .46f))
    }
}

/**
 * The desktop header, in the phone's design: wordmark left, the tab capsule in the middle with search at its end,
 * the server's status right. Mouse first: tabs carry their names and light on hover. Keys: Ctrl+1–4 switch tabs,
 * Ctrl+F or / opens search, Esc closes it.
 */
@Composable
fun DesktopHeader(current: Destination, onSelect: (Destination) -> Unit, query: String, onQuery: (String) -> Unit,
    searchFocus: FocusRequester, onBack: (() -> Unit)?, modifier: Modifier = Modifier, startSearching: Boolean = false) {
    var searching by remember { mutableStateOf(startSearching) }
    LaunchedEffect(query) { if (query.isNotEmpty()) searching = true }
    LaunchedEffect(searching) { if (searching) runCatching { delay(30); searchFocus.requestFocus() } }
    Box(modifier.fillMaxWidth().height(HeaderSpace).padding(horizontal = 24.dp)) {
        Row(Modifier.align(Alignment.CenterStart), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            if (onBack != null) GlassCircle(Icons.AutoMirrored.Filled.ArrowBack, "Back (Esc)", onClick = onBack)
            Wordmark()
        }
        Row(Modifier.align(Alignment.Center), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            if (searching) {
                Row(Modifier.width(520.dp).height(52.dp).desktopGlass().padding(horizontal = 18.dp), verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.Outlined.Search, null, tint = Color(0xFFF2F2F2), modifier = Modifier.size(20.dp))
                    Spacer(Modifier.width(10.dp))
                    Box(Modifier.weight(1f)) {
                        if (query.isEmpty()) Text(when (current) {
                            Destination.SHOWS -> "Search shows"; Destination.LIBRARY -> "Search your library"; else -> "Search movies and shows"
                        }, color = Color(0xFFB5B5B5), fontSize = 15.sp)
                        BasicTextField(query, onQuery, singleLine = true,
                            textStyle = LocalTextStyle.current.copy(color = Color(0xFFF5F5F5), fontSize = 15.sp), cursorBrush = SolidColor(Color.White),
                            modifier = Modifier.fillMaxWidth().focusRequester(searchFocus).onPreviewKeyEvent { k ->
                                if (k.type == KeyEventType.KeyDown && k.key == Key.Escape) { onQuery(""); searching = false; true } else false
                            })
                    }
                    Box(Modifier.size(28.dp).clip(CircleShape).pointerHoverIcon(PointerIcon.Hand).clickable { onQuery(""); searching = false },
                        contentAlignment = Alignment.Center) { Icon(Icons.Filled.Close, "Close search", tint = Color(0xFFD0D0D0), modifier = Modifier.size(18.dp)) }
                }
            } else {
                Row(Modifier.height(52.dp).desktopGlass().padding(4.dp), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                    Destination.entries.forEachIndexed { i, d -> Tab(d, d == current, "Ctrl+${i + 1}") { onSelect(d) } }
                }
                GlassCircle(Icons.Outlined.Search, "Search (Ctrl+F)", size = 52.dp) { searching = true }
            }
        }
        Box(Modifier.align(Alignment.CenterEnd)) { ServerStatus() }
    }
}

@Composable
private fun Tab(d: Destination, selected: Boolean, shortcut: String, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    val fill by animateColorAsState(when { selected -> Color.White.copy(alpha = .19f); hovered -> Color.White.copy(alpha = .08f); else -> Color.Transparent }, tween(140))
    TooltipArea(shortcut) {
        Row(Modifier.fillMaxHeight().clip(RoundedCornerShape(50)).background(fill).hoverable(interaction).pointerHoverIcon(PointerIcon.Hand)
            .clickable(onClick = onClick).padding(horizontal = 18.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(d.icon, null, tint = if (selected) Color.White else Color(0xFFB0B0B0), modifier = Modifier.size(20.dp))
            Spacer(Modifier.width(8.dp))
            Text(d.label, color = if (selected) Color.White else Color(0xFFC4C4C4), fontSize = 14.sp,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium)
        }
    }
}

/** A plain hover tooltip (the shortcut) under a control. */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun TooltipArea(text: String, content: @Composable () -> Unit) {
    androidx.compose.foundation.TooltipArea(tooltip = {
        Text(text, color = Color.White, fontSize = 12.sp, modifier = Modifier.clip(RoundedCornerShape(8.dp))
            .background(Color(0xF0202020)).padding(horizontal = 9.dp, vertical = 5.dp))
    }, delayMillis = 500, content = content)
}

@Composable
private fun Wordmark() {
    val mark = remember { runCatching { androidx.compose.ui.res.useResource("jask_wordmark.xml") {
        androidx.compose.ui.res.loadXmlImageVector(org.xml.sax.InputSource(it), androidx.compose.ui.unit.Density(1f)) } }.getOrNull() }
    if (mark != null) Icon(mark, "jaskTV", tint = Color(0xFFF4F4F4), modifier = Modifier.height(22.dp).width(128.dp))
    else Text("jaskTV", color = Color.White, fontWeight = FontWeight.Black, fontSize = 22.sp)
}

/** The jaskTV server this PC reads its own media from, as a glass pill: a dot, then what it holds. */
@Composable
private fun ServerStatus() {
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
    val s = server
    TooltipArea(when { !checked -> "Looking for the jaskTV server…"; s == null -> "No jaskTV server running on this PC"
        else -> "jaskTV server: ${s.first} movies, ${s.second} shows" }) {
        Row(Modifier.height(46.dp).desktopGlass().padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(8.dp).clip(CircleShape).background(when { !checked -> Color(0xFF8A8A8A); s != null -> Color(0xFF7BD88F); else -> Color(0xFFE5806B) }))
            Spacer(Modifier.width(9.dp))
            Text(if (s == null) "Server" else "${s.first + s.second} titles", color = Color(0xFFEDEDED), fontSize = 13.sp, fontWeight = FontWeight.Medium)
        }
    }
}
