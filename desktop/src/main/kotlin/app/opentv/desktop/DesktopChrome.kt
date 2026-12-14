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
import androidx.compose.material.icons.automirrored.filled.OpenInNew
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.ui.text.style.TextOverflow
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
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/** The phone's chrome glass (JaskGlassSurface's fallback look): dark translucent fill, top-lit sheen, specular rim. */
private val GlassFill = Color(0xD92A2A2A)
private val GlassSheen = Brush.verticalGradient(listOf(Color.White.copy(alpha = .14f), Color.Black.copy(alpha = .28f)))
private val GlassRim = Brush.verticalGradient(listOf(Color.White.copy(alpha = .38f), Color.White.copy(alpha = .06f), Color.White.copy(alpha = .12f)))

fun Modifier.desktopGlass(shape: Shape = RoundedCornerShape(50)): Modifier =
    clip(shape).background(GlassFill).background(GlassSheen).border(1.dp, GlassRim, shape)

/** Space above every page's content: clear of the window buttons at the top right. */
val HeaderSpace: Dp = 40.dp

/** The sidebar's width, and its gap to the window's edges. Pages run on under it and start at [PageStart]. */
val SidebarWidth: Dp = 236.dp
val SidebarGap: Dp = 12.dp
val PageStart: Dp = SidebarGap + SidebarWidth

/** Diagnostics: JASKTV_NO_GLASS=1 draws the sidebar without its blur. */
private val NoGlass = System.getenv("JASKTV_NO_GLASS") != null

/**
 * Frosted glass: blurs whatever is already drawn under this element (Skia's backdrop filter on a saved layer), then
 * its own content draws on top. Works because the page and the sidebar draw into the same canvas.
 */
fun Modifier.backdropBlur(radius: Dp, corner: Dp): Modifier = if (NoGlass) this else drawWithContent {
    val sigma = radius.toPx() / 2f
    drawIntoCanvas { canvas ->
        val n = canvas.nativeCanvas
        val count = n.save()
        n.clipRRect(org.jetbrains.skia.RRect.makeXYWH(0f, 0f, size.width, size.height, corner.toPx()), true)
        n.saveLayer(org.jetbrains.skia.Canvas.SaveLayerRec(org.jetbrains.skia.Rect.makeWH(size.width, size.height), null,
            org.jetbrains.skia.ImageFilter.makeBlur(sigma, sigma, org.jetbrains.skia.FilterTileMode.CLAMP), null,
            org.jetbrains.skia.Canvas.SaveLayerFlags()))
        n.restoreToCount(count)
    }
    drawContent()
}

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
 * The desktop sidebar: a floating glass panel down the left (the phone's chrome glass, not a black bar). Wordmark,
 * search, the four destinations with their names, and the server's status at the foot. Mouse first: everything
 * lights on hover and says its shortcut. Keys: Ctrl+1–4 switch, Ctrl+F searches, Esc clears the search.
 */
@Composable
fun DesktopSidebar(current: Destination, onSelect: (Destination) -> Unit, query: String, onQuery: (String) -> Unit,
    searchFocus: FocusRequester, watching: List<Watching> = emptyList(), onResume: (Watching) -> Unit = {}, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(24.dp)
    Column(modifier.width(SidebarWidth).fillMaxHeight().backdropBlur(48.dp, 24.dp).clip(shape)
        .background(Color(0xFF18181A).copy(alpha = .42f))
        .background(Brush.verticalGradient(listOf(Color.White.copy(alpha = .09f), Color.White.copy(alpha = .02f), Color.White.copy(alpha = .04f))))
        .border(1.dp, GlassRim, shape).padding(horizontal = 14.dp, vertical = 22.dp)) {
        Box(Modifier.padding(start = 10.dp, bottom = 22.dp)) { Wordmark() }
        SearchField(current, query, onQuery, searchFocus)
        Spacer(Modifier.height(18.dp))
        Destination.entries.forEachIndexed { i, d ->
            NavItem(d, d == current && query.isEmpty(), "Ctrl+${i + 1}") { onSelect(d) }
            Spacer(Modifier.height(4.dp))
        }
        // Keep watching: what you're part way through, resumed in one click. As many as fit above the server status.
        if (watching.isNotEmpty()) {
            Text("KEEP WATCHING", color = Color.White.copy(alpha = .45f), fontSize = 11.sp, fontWeight = FontWeight.SemiBold,
                letterSpacing = 1.2.sp, modifier = Modifier.padding(start = 12.dp, top = 22.dp, bottom = 8.dp))
            BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
                val fits = ((maxHeight.value - 8f) / 62f).toInt().coerceAtLeast(0)
                Column { watching.take(fits).forEach { w -> KeepWatchingRow(w) { onResume(w) }; Spacer(Modifier.height(4.dp)) } }
            }
        } else Spacer(Modifier.weight(1f))
        ServerStatus()
    }
}

@Composable
private fun SearchField(current: Destination, query: String, onQuery: (String) -> Unit, focus: FocusRequester) {
    var focused by remember { mutableStateOf(false) }
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    val shape = RoundedCornerShape(50)
    Row(Modifier.fillMaxWidth().height(42.dp).clip(shape)
        .background(Color.White.copy(alpha = if (focused) .14f else if (hovered) .1f else .07f))
        .border(1.dp, Color.White.copy(alpha = if (focused) .35f else .1f), shape)
        .hoverable(interaction).pointerHoverIcon(PointerIcon.Text).clickable(interaction, null) { runCatching { focus.requestFocus() } }
        .padding(horizontal = 14.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Outlined.Search, null, tint = Color(0xFFD8D8D8), modifier = Modifier.size(18.dp))
        Spacer(Modifier.width(9.dp))
        Box(Modifier.weight(1f)) {
            if (query.isEmpty()) Text(if (focused) when (current) { Destination.LIBRARY -> "Your library"; else -> "Movies and shows" } else "Search",
                color = Color(0xFFA8A8A8), fontSize = 14.sp)
            BasicTextField(query, onQuery, singleLine = true,
                textStyle = LocalTextStyle.current.copy(color = Color(0xFFF5F5F5), fontSize = 14.sp), cursorBrush = SolidColor(Color.White),
                modifier = Modifier.fillMaxWidth().focusRequester(focus).onFocusChanged { focused = it.isFocused }.onPreviewKeyEvent { k ->
                    if (k.type == KeyEventType.KeyDown && k.key == Key.Escape && query.isNotEmpty()) { onQuery(""); true } else false
                })
        }
        if (query.isNotEmpty()) Box(Modifier.size(24.dp).clip(CircleShape).pointerHoverIcon(PointerIcon.Hand).clickable { onQuery("") },
            contentAlignment = Alignment.Center) { Icon(Icons.Filled.Close, "Clear search", tint = Color(0xFFD0D0D0), modifier = Modifier.size(16.dp)) }
        else if (!focused) Text("Ctrl+F", color = Color(0xFF8A8A8A), fontSize = 11.sp)
    }
}

@Composable
private fun NavItem(d: Destination, selected: Boolean, shortcut: String, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    val fill by animateColorAsState(when { selected -> Color.White.copy(alpha = .17f); hovered -> Color.White.copy(alpha = .08f); else -> Color.Transparent }, tween(140))
    Row(Modifier.fillMaxWidth().height(44.dp).clip(RoundedCornerShape(14.dp)).background(fill).hoverable(interaction).pointerHoverIcon(PointerIcon.Hand)
        .clickable(onClick = onClick).padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(d.icon, null, tint = if (selected) Color.White else Color(0xFFB0B0B0), modifier = Modifier.size(20.dp))
        Spacer(Modifier.width(12.dp))
        Text(d.label, color = if (selected) Color.White else Color(0xFFC8C8C8), fontSize = 14.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium, modifier = Modifier.weight(1f))
        if (hovered) Text(shortcut, color = Color(0xFF8A8A8A), fontSize = 11.sp)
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

/** The jaskTV server this PC reads its own media from, at the sidebar's foot: a dot, then what it holds. */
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
    // The server's row: what it is, whether it's up, what it holds; clicking opens its dashboard in the browser.
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    TooltipArea(if (s != null) "Open the server's dashboard" else "Start the jaskTV server from the tray to see your own media") {
        Row(Modifier.fillMaxWidth().height(52.dp).clip(RoundedCornerShape(14.dp)).background(Color.White.copy(alpha = if (hovered) .08f else 0f))
            .hoverable(interaction).pointerHoverIcon(PointerIcon.Hand)
            .clickable(interaction, null) { runCatching { java.awt.Desktop.getDesktop().browse(java.net.URI(ServerMedia.BASE)) } }
            .padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(34.dp)) {
                Box(Modifier.fillMaxSize().clip(RoundedCornerShape(10.dp)).background(Color.White.copy(alpha = .08f)), contentAlignment = Alignment.Center) {
                    Icon(Icons.Outlined.Dns, null, tint = Color(0xFFD0D0D0), modifier = Modifier.size(18.dp))
                }
                Box(Modifier.align(Alignment.BottomEnd).offset(3.dp, 3.dp).size(11.dp).clip(CircleShape).background(Color(0xFF151517)).padding(2.dp)
                    .clip(CircleShape).background(when { !checked -> Color(0xFF8A8A8A); s != null -> Color(0xFF7BD88F); else -> Color(0xFFE5806B) }))
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text("Your server", color = Color(0xFFF0F0F0), fontSize = 13.sp, fontWeight = FontWeight.Medium)
                Text(when { !checked -> "Looking…"; s == null -> "Not running"; else -> "${s.first} films · ${s.second} shows" },
                    color = Color.White.copy(alpha = .55f), fontSize = 11.sp, maxLines = 1)
            }
            if (hovered && s != null) Icon(Icons.AutoMirrored.Filled.OpenInNew, null, tint = Color(0xFF9A9A9A), modifier = Modifier.size(15.dp))
        }
    }
}

/** One Keep watching row: a still with your progress under it, the title, and the episode or time left. */
@Composable
private fun KeepWatchingRow(w: Watching, onClick: () -> Unit) {
    val hover = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    val hovered by hover.collectIsHoveredAsState()
    TooltipArea(if (w.play != null) "Resume" else "Open") {
        Row(Modifier.fillMaxWidth().height(58.dp).clip(RoundedCornerShape(12.dp))
            .background(Color.White.copy(alpha = if (hovered) .08f else 0f))
            .hoverable(hover).clickable(hover, null, onClick = onClick).padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.width(72.dp).height(41.dp).clip(RoundedCornerShape(7.dp)).background(Color(0xFF26231F))) {
                coil3.compose.AsyncImage(w.art ?: w.title.poster, null, contentScale = androidx.compose.ui.layout.ContentScale.Crop, modifier = Modifier.fillMaxSize())
                if (hovered && w.play != null) Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = .35f)), contentAlignment = Alignment.Center) {
                    Icon(Icons.Filled.PlayArrow, null, tint = Color.White, modifier = Modifier.size(20.dp))
                }
                Box(Modifier.align(Alignment.BottomStart).fillMaxWidth().height(3.dp).background(Color.Black.copy(alpha = .45f))) {
                    Box(Modifier.fillMaxHeight().fillMaxWidth(w.progress.coerceIn(0.02f, 1f)).background(Color.White))
                }
            }
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f)) {
                Text(w.name, color = Color(0xFFF2F2F2), fontSize = 13.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(listOfNotNull(w.detail, w.left).joinToString(" · "), color = Color.White.copy(alpha = .55f), fontSize = 11.sp,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}
