/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyListPrefetchStrategy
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
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ColorMatrix
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Shared visual data for a catalogue card. Android and desktop adapt their own repositories to this shape. */
@Immutable
data class SharedMediaCard(
    val key: String,
    val title: String,
    val poster: String? = null,
    val backdrop: String? = null,
    val year: Int? = null,
    val rating: Double? = null,
    val overview: String? = null,
    val rank: Int? = null,
    val network: String? = null,
    val networkLogo: String? = null,
    val status: String? = null,
    val quality: Int = 0,
    val available: Boolean = true,
    val comingSoon: String? = null,
    /** On your jaskTV server: a small mark on the poster. */
    val owned: Boolean = false,
    /** The title's logo art (TMDB): the hero shows it in place of the name when it loads. */
    val logo: String? = null,
)

@Immutable
data class SharedMediaShelf(
    val key: String,
    val title: String,
    val style: SharedMediaShelfStyle,
    val items: List<SharedMediaCard>,
)

enum class SharedMediaShelfStyle { POSTERS, WIDE }

@Immutable
data class SharedMediaHome(
    val featured: List<SharedMediaCard>,
    val sections: List<SharedMediaShelf>,
    val allTitle: String = "",
    val all: List<SharedMediaCard> = emptyList(),
)

@Composable
fun SharedMediaHomeScreen(
    home: SharedMediaHome,
    modifier: Modifier = Modifier,
    wash: () -> Color = { Color(0xFF141312) },
    onOpen: (SharedMediaCard) -> Unit,
    onFeaturedChange: (SharedMediaCard) -> Unit = {},
    afterHero: (LazyGridScope.() -> Unit)? = null,
    grid: LazyGridState = rememberLazyGridState(),
) {
    val wide = LocalLayoutClass.current.isWide
    // Logos change independently of the shelves. Queue each shelf's actual artwork off the UI thread.
    val imageContext = LocalJaskImageContext.current
    LaunchedEffect(imageContext, home.sections, home.all) {
        if (imageContext == null) return@LaunchedEffect
        withContext(Dispatchers.Default) {
            val (wideShelves, posters) = home.sections.partition { it.style == SharedMediaShelfStyle.WIDE }
            prefetchJaskImages(imageContext, wideShelves.flatMap { it.items }.mapNotNull { it.backdrop ?: it.poster }.distinct(), JaskImageSize.BACKDROP)
            prefetchJaskImages(imageContext, (posters.flatMap { it.items } + home.all).mapNotNull { it.poster }.distinct(), JaskImageSize.POSTER)
        }
    }
    LaunchedEffect(home.featured.isEmpty(), home.all.firstOrNull()?.key) {
        if (home.featured.isEmpty()) home.all.firstOrNull()?.let(onFeaturedChange)
    }
    BoxWithConstraints(modifier.fillMaxSize()) {
        val viewportHeight = maxHeight
        LazyVerticalGrid(
            columns = if (wide) GridCells.Adaptive(150.dp) else GridCells.Fixed(3),
            state = grid,
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(start = 16.dp + LocalSharedPageStart.current, end = 16.dp, bottom = 48.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            sharedMediaHome(home, wide, viewportHeight, wash, onOpen, onFeaturedChange, afterHero = afterHero)
        }
    }
}

typealias HomePoster = @Composable (SharedMediaCard, () -> Unit) -> Unit
typealias HomeHeroBadges = @Composable (SharedMediaCard, Boolean) -> Unit

/** The same feed inside a platform's grid. Android's grid also hosts paged results and the server library. */
fun LazyGridScope.sharedMediaHome(
    home: SharedMediaHome,
    wide: Boolean,
    viewportHeight: Dp,
    wash: () -> Color,
    onOpen: (SharedMediaCard) -> Unit,
    onFeaturedChange: (SharedMediaCard) -> Unit,
    poster: HomePoster = { card, open -> SharedMediaPosterCard(card, onClick = open) },
    badges: HomeHeroBadges = { card, center -> SharedHeroFacts(card, center) },
    headerSpace: @Composable () -> Unit = { Spacer(Modifier.height(72.dp)) },
    afterHero: (LazyGridScope.() -> Unit)? = null,
) {
    if (home.featured.isNotEmpty()) {
        item(key = "home-featured", span = { GridItemSpan(maxLineSpan) }) {
            val start = LocalSharedPageStart.current
            SharedFeatured(home.featured, Modifier.homeBleed(16.dp + start, 16.dp), viewportHeight, wash, onOpen, onFeaturedChange, badges)
        }
    } else {
        item(key = "home-top", span = { GridItemSpan(maxLineSpan) }) { headerSpace() }
    }
    afterHero?.invoke(this)
    home.sections.forEachIndexed { index, shelf ->
        item(key = "home-h-${shelf.key}", span = { GridItemSpan(maxLineSpan) }) {
            Text(shelf.title, color = Color(0xFFF4F4F4), style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = if (index == 0 && home.featured.isNotEmpty()) 0.dp else 10.dp))
        }
        when {
            wide -> item(key = "home-shelf-${shelf.key}", span = { GridItemSpan(maxLineSpan) }) {
                SharedHomeShelf(shelf, poster, onOpen)
            }
            shelf.style == SharedMediaShelfStyle.POSTERS -> items(shelf.items.take(6), key = { "home-${shelf.key}-${it.key}" }) { card ->
                poster(card) { onOpen(card) }
            }
            else -> shelf.items.take(4).chunked(2).forEachIndexed { row, pair ->
                item(key = "home-${shelf.key}-row$row", span = { GridItemSpan(maxLineSpan) }) {
                    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        pair.forEach { card -> SharedMediaWideCard(card, Modifier.weight(1f)) { onOpen(card) } }
                        repeat(2 - pair.size) { Spacer(Modifier.weight(1f)) }
                    }
                }
            }
        }
    }
    if (home.all.isNotEmpty()) {
        item(key = "home-all", span = { GridItemSpan(maxLineSpan) }) {
            Text(home.allTitle, color = SharedInk, style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = 12.dp))
        }
        items(home.all, key = { "all-${it.key}" }) { card -> poster(card) { onOpen(card) } }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SharedHomeShelf(shelf: SharedMediaShelf, poster: HomePoster, onOpen: (SharedMediaCard) -> Unit) {
    val prefetch = remember { LazyListPrefetchStrategy(nestedPrefetchItemCount = 12) }
    val state = rememberLazyListState(prefetchStrategy = prefetch)
    val tv = LocalLayoutClass.current == LayoutClass.TV
    val focus = rememberJaskShelfFocus(state)
    val start = LocalSharedPageStart.current
    val modifier = Modifier.homeBleed(16.dp + start, 16.dp).then(if (tv) Modifier.jaskSlot("home-shelf-${shelf.key}").jaskShelf(focus) else Modifier)
    LazyRow(modifier, state = state, contentPadding = PaddingValues(start = 16.dp + start, end = 16.dp), horizontalArrangement = Arrangement.spacedBy(14.dp)) {
        itemsIndexed(shelf.items, key = { _, card -> "shelf-${shelf.key}-${card.key}" }) { index, card ->
            val entry = if (tv) Modifier.jaskShelfItem(focus, index) else Modifier
            if (shelf.style == SharedMediaShelfStyle.WIDE) {
                SharedMediaWideCard(card, entry.width(340.dp)) { onOpen(card) }
            } else {
                Box(entry.width(158.dp)) { poster(card) { onOpen(card) } }
            }
        }
    }
}

/** Lets a full-span grid item ignore the grid's side padding. */
fun Modifier.homeBleed(side: Dp): Modifier = homeBleed(side, side)

/** As [homeBleed], by different amounts each side (the desktop's page runs on under its sidebar). */
fun Modifier.homeBleed(start: Dp, end: Dp): Modifier = layout { measurable, constraints ->
    val (left, right) = start.roundToPx() to end.roundToPx()
    val width = constraints.maxWidth + left + right
    val placeable = measurable.measure(constraints.copy(minWidth = width, maxWidth = width))
    layout(constraints.maxWidth, placeable.height) { placeable.place(-left, 0) }
}

@OptIn(ExperimentalFoundationApi::class, androidx.compose.ui.ExperimentalComposeUiApi::class)
@Composable
fun SharedFeatured(
    titles: List<SharedMediaCard>,
    modifier: Modifier,
    viewportHeight: Dp,
    wash: () -> Color,
    onOpen: (SharedMediaCard) -> Unit,
    onFeaturedChange: (SharedMediaCard) -> Unit = {},
    badges: HomeHeroBadges = { card, center -> SharedHeroFacts(card, center) },
) {
    if (titles.isEmpty()) return
    val wide = LocalLayoutClass.current.isWide
    val tv = LocalLayoutClass.current == LayoutClass.TV
    val pager = rememberPagerState { titles.size }
    val scope = rememberCoroutineScope()
    val featuredChange by rememberUpdatedState(onFeaturedChange)
    val current = titles[pager.currentPage.coerceIn(0, titles.lastIndex)]
    val settled = titles[pager.settledPage.coerceIn(0, titles.lastIndex)]
    LaunchedEffect(settled) { featuredChange(settled) }
    var heroFocused by remember { mutableStateOf(false) }
    LaunchedEffect(pager.settledPage, titles.size, heroFocused) {
        if (!heroFocused && titles.size > 1) {
            delay(14_000)
            if (!pager.isScrollInProgress) pager.animateScrollToPage((pager.settledPage + 1) % titles.size, animationSpec = tween(1_100))
        }
    }
    val hero = LocalSharedHeroSize.current
    val height = (viewportHeight * hero.fraction).coerceIn(hero.min, hero.max)
    val density = LocalDensity.current
    val heroPx = with(density) { height.toPx() }
    val tail = with(density) { 200.dp.toPx() }
    var top by remember { mutableFloatStateOf(0f) }
    val visible = { ((heroPx + top) / (heroPx * .6f)).coerceIn(0f, 1f) }
    // Only fade while passing under an in-app header. Desktop scrolls the art with the rest of the page.
    val fadeUnderHeader = wide && hero.topInset > 0.dp
    val bounds = if (wide) Modifier.heroOverhang(HeroOverlap).height(height + HeroOverlap)
        .then(if (fadeUnderHeader) Modifier.onGloballyPositioned { top = it.positionInRoot().y } else Modifier)
    else Modifier.aspectRatio(0.9f).drawBehind {
        val ink = wash()
        drawRect(Brush.verticalGradient(listOf(ink, ink.copy(alpha = 0f)), startY = size.height - 1f, endY = size.height + tail),
            topLeft = Offset(0f, size.height - 1f), size = Size(size.width, tail))
    }
    Box(modifier.fillMaxWidth().then(bounds)) {
        HorizontalPager(pager, Modifier.fillMaxSize().then(if (fadeUnderHeader) Modifier.graphicsLayer { alpha = visible() } else Modifier),
            key = { titles[it].key }, beyondViewportPageCount = 1) { page ->
            val card = titles[page]
            val art = card.backdrop ?: card.poster
            Box(Modifier.fillMaxSize()) {
                if (wide) {
                    Box(Modifier.fillMaxSize().drawWithContent {
                        drawContent()
                        val ink = wash()
                        val start = heroPx - 24.dp.toPx()
                        drawRect(Brush.verticalGradient(0f to ink.copy(alpha = 0f), .45f to ink.copy(alpha = .4f), 1f to ink,
                            startY = start, endY = size.height), topLeft = Offset(0f, start))
                    }) {
                        JaskImage(art, null, Modifier.fillMaxSize().padding(top = hero.topInset), ContentScale.Crop,
                            Alignment.TopCenter, size = JaskImageSize.HERO)
                        Box(Modifier.fillMaxSize().drawBehind { heroScrims(heroPx, hero.topInset.toPx(), wash()) })
                    }
                } else {
                    JaskImage(art, null, Modifier.fillMaxSize(), ContentScale.Crop, Alignment.TopCenter, size = JaskImageSize.HERO)
                    Box(Modifier.fillMaxSize().background(Brush.verticalGradient(
                        0f to Color.Black.copy(alpha = .55f), .2f to Color.Transparent, .55f to Color.Transparent,
                        .8f to Color.Black.copy(alpha = .18f), 1f to Color.Transparent)))
                    Box(Modifier.fillMaxSize().drawBehind {
                        val ink = wash()
                        drawRect(Brush.verticalGradient(.5f to ink.copy(alpha = 0f), .8f to ink.copy(alpha = .75f), 1f to ink))
                    })
                }
                Box(Modifier.fillMaxWidth().then(if (wide) Modifier.height(height) else Modifier.fillMaxHeight())
                    // No hover or press tint: over the whole artwork it reads as the hero dimming.
                    .focusProperties { canFocus = false }.clickable(remember { MutableInteractionSource() }, null) { onOpen(card) })
            }
        }
        // Only the artwork slides. Text and controls keep their position, including d-pad focus.
        val textAlpha = remember { Animatable(1f) }
        LaunchedEffect(current.key) { textAlpha.snapTo(0f); textAlpha.animateTo(1f, tween(260)) }
        Box(Modifier.fillMaxWidth().then(if (wide) Modifier.height(height) else Modifier.fillMaxHeight())) {
            if (wide) {
                Row(Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(start = 44.dp + LocalSharedPageStart.current, end = 44.dp, bottom = 36.dp),
                    verticalAlignment = Alignment.Bottom) {
                    // The fade is read in composition (a few frames per page change): read only in a graphicsLayer or draw
                    // lambda, the desktop never redrew it after the first frame and the title stayed invisible.
                    val fade = textAlpha.value
                    Column(Modifier.weight(1f).graphicsLayer { alpha = fade * visible() }) {
                        Column(Modifier.widthIn(max = 600.dp)) { SharedHeroText(current, center = false, badges) }
                    }
                    Spacer(Modifier.width(32.dp))
                    val focus = if (tv) Modifier.jaskSlot("home-featured").onFocusChanged { heroFocused = it.hasFocus }
                        .focusProperties {
                            exit = { direction ->
                                val step = when (direction) {
                                    FocusDirection.Left -> -1
                                    FocusDirection.Right -> 1
                                    else -> 0
                                }
                                if (step == 0) FocusRequester.Default else {
                                    if (titles.size > 1) scope.launch {
                                        val next = (pager.currentPage + step + titles.size) % titles.size
                                        pager.animateScrollToPage(next, animationSpec = tween(450))
                                    }
                                    FocusRequester.Cancel
                                }
                            }
                        }.focusGroup() else Modifier.onFocusChanged { heroFocused = it.hasFocus }
                    Box(focus) { SharedHeroDetailsButton { onOpen(current) } }
                }
            } else {
                Column(Modifier.align(Alignment.BottomCenter).fillMaxWidth().padding(start = 24.dp, end = 24.dp, bottom = 18.dp)
                    .graphicsLayer { alpha = textAlpha.value }, horizontalAlignment = Alignment.CenterHorizontally) {
                    SharedHeroText(current, center = true, badges)
                }
            }
        }
        if (titles.size > 1) Row(Modifier.align(if (wide) Alignment.BottomStart else Alignment.BottomCenter)
            .padding(start = if (wide) 44.dp + LocalSharedPageStart.current else 0.dp, bottom = if (wide) HeroOverlap + 14.dp else 4.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            repeat(titles.size) { page ->
                val selected = page == pager.currentPage
                Box(Modifier.size(if (selected) 7.dp else 5.dp).clip(CircleShape)
                    .background(if (selected) Color.White else Color.White.copy(alpha = .4f)))
            }
        }
    }
}

@Composable
private fun SharedHeroText(card: SharedMediaCard, center: Boolean, badges: HomeHeroBadges) {
    val alignment = if (center) TextAlign.Center else TextAlign.Start
    val name = @Composable { m: Modifier -> Text(card.title, color = Color.White,
        style = if (center) MaterialTheme.typography.headlineMedium else MaterialTheme.typography.displaySmall,
        fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = alignment, modifier = m) }
    var failed by remember(card.logo) { mutableStateOf(false) }
    var shown by remember(card.logo) { mutableStateOf(false) }
    if (card.logo == null || failed) name(Modifier)
    else Box(Modifier.widthIn(max = if (center) 280.dp else 440.dp).fillMaxWidth().height(if (center) 88.dp else 130.dp),
        contentAlignment = if (center) Alignment.BottomCenter else Alignment.BottomStart) {
        // The name holds the logo's place until it has loaded.
        if (!shown) name(Modifier)
        JaskImage(card.logo, card.title, Modifier.matchParentSize(), ContentScale.Fit,
            if (center) Alignment.BottomCenter else Alignment.BottomStart, alpha = if (shown) 1f else 0f,
            onResult = { ok -> if (ok) shown = true else failed = true })
    }
    Spacer(Modifier.height(if (center) 8.dp else 10.dp))
    badges(card, center)
    card.overview?.takeIf(String::isNotBlank)?.let {
        Spacer(Modifier.height(if (center) 8.dp else 12.dp))
        Text(it, color = Color(0xFFDADADA),
            style = if (center) MaterialTheme.typography.bodySmall else MaterialTheme.typography.bodyMedium,
            maxLines = if (center) 2 else 3, overflow = TextOverflow.Ellipsis, textAlign = alignment)
    }
}

@Composable
private fun SharedHeroDetailsButton(onClick: () -> Unit) {
    val shape = RoundedCornerShape(50)
    Row(Modifier.jaskFocusLift(key = "hero:open").jaskFocusEntry().height(52.dp).clip(shape).jaskWhiteFill(shape)
        .clickable(onClick = onClick).padding(horizontal = 26.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Outlined.Info, null, tint = Color.White, modifier = Modifier.size(24.dp))
        Spacer(Modifier.width(6.dp))
        Text("Details", color = Color.White, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
    }
}

@Composable
private fun SharedHeroFacts(card: SharedMediaCard, center: Boolean) {
    val text = listOfNotNull(card.rank?.let { "#$it this week" }, card.year?.toString(), card.network, card.status,
        card.rating?.takeIf { it > 0 }?.let { "★ ${ratingText(it)}" }, sharedQuality(card.quality),
        card.comingSoon ?: "Not on your sources".takeUnless { card.available }).joinToString("  ·  ")
    if (text.isNotEmpty()) Text(text, color = SharedMuted, style = MaterialTheme.typography.bodyMedium,
        maxLines = 1, overflow = TextOverflow.Ellipsis, textAlign = if (center) TextAlign.Center else TextAlign.Start)
}

@Composable
fun SharedMediaPosterCard(card: SharedMediaCard, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    val shape = RoundedCornerShape(8.dp)
    val glass = card.rank != null || !card.available || sharedQuality(card.quality) != null || !card.networkLogo.isNullOrBlank()
    var loaded by remember(card.poster) { mutableStateOf(false) }
    Column(modifier.fillMaxWidth().hoverable(interaction).jaskCard(interaction, key = "poster:${card.title}:${card.poster}", onClick = onClick)
        .padding(start = 2.dp, end = 2.dp, bottom = 2.dp, top = 7.dp)) {
        // The art is clipped to its corners; the badges sit in the box around it, so the top ones can overhang.
        Box(Modifier.fillMaxWidth().aspectRatio(2f / 3f)) {
            Box(Modifier.matchParentSize().shadow(if (hovered) 12.dp else 5.dp, shape, clip = true)
                .background(SharedCard).jaskCardArt(interaction, 8.dp)) {
                JaskImage(card.poster, null, Modifier.fillMaxSize(), ContentScale.Crop,
                    alpha = if (card.available) 1f else .7f, colorFilter = UnavailableFilter.takeUnless { card.available }, size = JaskImageSize.POSTER,
                    onResult = { loaded = it })
            }
            // Both badges sample the same small copy, made from the poster once Coil has decoded it.
            val frost = if (glass && loaded) rememberPosterFrost(card.poster, 24) else null
            SharedPosterBadges(card, frost, Modifier.matchParentSize())
        }
        Text(card.title, color = if (card.available) SharedInk else SharedDim, style = MaterialTheme.typography.labelLarge,
            minLines = 2, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 5.dp))
    }
}

/**
 * A poster's marks, as the Android app draws them (PosterArt in CanonicalMoviesBrowser.kt): the rank in a frosted circle
 * and the quality (outlined "4K") with the network's logo in a frosted pill, both overhanging the top corners by 6dp;
 * the score with its TMDB tag and the status as dark chips at the foot; a check when it's on your server.
 */
@Composable
private fun SharedPosterBadges(card: SharedMediaCard, frost: ImageBitmap?, modifier: Modifier) {
    val o = 6.dp
    val chip = Color.Black.copy(alpha = .7f)
    val small = MaterialTheme.typography.labelSmall
    Box(modifier) {
        Row(Modifier.align(Alignment.BottomStart).padding(5.dp), horizontalArrangement = Arrangement.spacedBy(3.dp),
            verticalAlignment = Alignment.CenterVertically) {
            card.rating?.takeIf { it > 0 }?.let { r ->
                Row(Modifier.clip(RoundedCornerShape(5.dp)).background(chip).padding(horizontal = 4.dp, vertical = 2.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    Text("TMDB", color = Color.Black, style = small.copy(fontSize = 7.sp, lineHeight = 8.sp), fontWeight = FontWeight.Black, maxLines = 1,
                        modifier = Modifier.clip(RoundedCornerShape(2.dp)).background(Color(0xFF01B4E4)).padding(horizontal = 2.dp))
                    Spacer(Modifier.width(3.dp))
                    Text(ratingText(r), color = Color(0xFFF2F2F2), style = small.copy(fontSize = 10.sp, lineHeight = 12.sp), maxLines = 1)
                }
            }
            card.status?.let {
                Text(it, color = Color(0xFFF2F2F2), style = small.copy(fontSize = 10.sp, lineHeight = 12.sp), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.clip(RoundedCornerShape(5.dp)).background(chip).padding(horizontal = 5.dp, vertical = 2.dp))
            }
        }
        if (card.owned) Box(Modifier.align(Alignment.BottomEnd).padding(6.dp).size(20.dp).clip(CircleShape).background(Color.White),
            contentAlignment = Alignment.Center) {
            Icon(Icons.Filled.Check, "On your server", tint = Color.Black, modifier = Modifier.size(14.dp))
        }
        card.rank?.let { rank ->
            PosterGlass(card, frost, CircleShape, Modifier.align(Alignment.TopStart).offset(-o, -o).size(24.dp)) {
                Text("$rank", color = Color.White, fontWeight = FontWeight.Bold, style = small.copy(fontSize = 12.sp, lineHeight = 12.sp), modifier = Modifier.align(Alignment.Center))
            }
        }
        val quality = sharedQuality(card.quality)
        val logo = card.networkLogo?.takeIf(String::isNotBlank)
        if (!card.available || quality != null || logo != null) {
            PosterGlass(card, frost, RoundedCornerShape(50), Modifier.align(Alignment.TopEnd).offset(o, -o).height(20.dp)) {
            Row(Modifier.fillMaxHeight().padding(horizontal = 6.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                when {
                    card.comingSoon != null -> Text(card.comingSoon, color = Color.White, style = small.copy(fontSize = 9.sp, lineHeight = 10.sp))
                    !card.available -> Text("Not on your sources", color = Color(0xFFFFC7BD), style = small.copy(fontSize = 9.sp, lineHeight = 10.sp))
                    quality != null -> Text(quality, color = Color.White, style = small.copy(fontSize = 9.sp, lineHeight = 10.sp, letterSpacing = 0.3.sp),
                        fontWeight = FontWeight.Bold, modifier = Modifier.border(1.dp, Color.White.copy(alpha = .8f), RoundedCornerShape(3.dp)).padding(horizontal = 3.dp))
                }
                // Network logos as white silhouettes, so dark marks (HBO, ABC) read on the glass.
                logo?.let { JaskImage(it, card.network, Modifier.height(10.dp).widthIn(max = 34.dp), ContentScale.Fit, colorFilter = ColorFilter.tint(Color.White)) }
            }
            }
        }
    }
}

/** The badge draws its slice of the blurred poster, with [GlassBleed] for the overhang, then a sheen and rim. */
@Composable
private fun PosterGlass(card: SharedMediaCard, frost: ImageBitmap?, shape: Shape, modifier: Modifier, content: @Composable BoxScope.() -> Unit) {
    // Where this badge sits on the poster, read while drawing (no recomposition when it's placed).
    val at = remember { floatArrayOf(0f, 0f, 0f, 0f) }
    val bleed = with(LocalDensity.current) { GlassBleed.toPx() }
    val filter = UnavailableFilter.takeUnless { card.available }
    Box(modifier.onPlaced { c ->
        val p = c.positionInParent(); val s = c.parentLayoutCoordinates?.size
        at[0] = p.x; at[1] = p.y; at[2] = (s?.width ?: 0).toFloat(); at[3] = (s?.height ?: 0).toFloat()
    }.shadow(3.dp, shape, clip = true).drawBehind {
        if (frost == null || at[2] <= 0f) { drawRect(Color.Black.copy(alpha = .45f)); return@drawBehind }
        drawImage(frost, dstOffset = IntOffset((-at[0] - bleed).toInt(), (-at[1] - bleed).toInt()),
            dstSize = IntSize((at[2] + 2 * bleed).toInt(), (at[3] + 2 * bleed).toInt()),
            filterQuality = FilterQuality.Low, colorFilter = filter)
    }.background(BadgeSheen).border(1.dp, BadgeRim, shape), contentAlignment = Alignment.Center, content = content)
}

private val GlassBleed = 12.dp
private val BadgeSheen = Brush.verticalGradient(listOf(Color.White.copy(alpha = .16f), Color.Black.copy(alpha = .38f)))
private val BadgeRim = Brush.verticalGradient(listOf(Color.White.copy(alpha = .45f), Color.White.copy(alpha = .08f)))

@Composable
private fun BadgeText(text: String, modifier: Modifier = Modifier) {
    Text(text, color = Color.White, style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold,
        maxLines = 1, overflow = TextOverflow.Ellipsis,
        modifier = modifier.clip(RoundedCornerShape(6.dp)).background(Color.Black.copy(alpha = .72f)).padding(horizontal = 6.dp, vertical = 4.dp))
}

@Composable
fun SharedMediaWideCard(card: SharedMediaCard, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    Box(modifier.jaskCard(interaction, key = "wide:${card.key}", onClick = onClick).aspectRatio(16f / 9f)
        .clip(RoundedCornerShape(10.dp)).background(SharedCard).jaskCardArt(interaction)) {
        JaskImage(card.backdrop ?: card.poster, null, Modifier.fillMaxSize(), ContentScale.Crop,
            alpha = if (card.available) 1f else .7f, colorFilter = UnavailableFilter.takeUnless { card.available }, size = JaskImageSize.BACKDROP)
        Box(Modifier.fillMaxSize().background(Brush.verticalGradient(.45f to Color.Transparent, 1f to Color.Black.copy(alpha = .8f))))
        if (!card.available) BadgeText(card.comingSoon ?: "Not on your sources", Modifier.align(Alignment.TopEnd).padding(6.dp))
        Column(Modifier.align(Alignment.BottomStart).padding(8.dp)) {
            Text(card.title, color = SharedInk, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            val subtitle = listOfNotNull(card.network, card.status, card.year?.toString().takeIf { card.network == null },
                card.rating?.takeIf { it > 0 }?.let { "★ ${ratingText(it)}" }).joinToString(" · ")
            if (subtitle.isNotBlank()) Text(subtitle, color = SharedMuted, style = MaterialTheme.typography.labelSmall,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

private val SharedInk = Color(0xFFF4F1ED)
private val SharedMuted = Color(0xFFD0D0D0)
private val SharedDim = Color(0xFFA9A49F)
private val SharedCard = Color(0xFF282522)
private val UnavailableFilter = ColorFilter.colorMatrix(ColorMatrix().apply { setToSaturation(.25f) })

private fun ratingText(value: Double) = ((value * 10 + .5).toInt() / 10.0).toString()

private fun sharedQuality(rank: Int): String? = when {
    rank >= 500 -> "8K"
    rank >= 400 -> "4K"
    rank >= 200 -> "HD"
    rank >= 100 -> "SD"
    else -> null
}

/** The wide hero's height and the space above its art for an in-app header. */
data class SharedHeroSize(val fraction: Float = .74f, val min: Dp = 340.dp, val max: Dp = 680.dp, val topInset: Dp = HeroShift)
val LocalSharedHeroSize = androidx.compose.runtime.staticCompositionLocalOf { SharedHeroSize() }

/**
 * Where a wide page's content starts: 0 on TV and phone; the desktop's sidebar width, so the hero and shelves run
 * on under its glass while text and the first poster start beside it.
 */
val LocalSharedPageStart = androidx.compose.runtime.staticCompositionLocalOf { 0.dp }
