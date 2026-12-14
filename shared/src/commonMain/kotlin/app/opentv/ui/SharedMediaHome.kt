/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay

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
    val allTitle: String,
    val all: List<SharedMediaCard>,
)

/** The shell supplies its platform image loader; the shared catalogue owns sizing, placement and transitions. */
typealias SharedMediaImage = @Composable (
    String?, Modifier, ContentScale, Alignment, Float,
) -> Unit

/** Shared catalogue home for wide layouts and a reusable feed for the Android paged grid. */
@Composable
fun SharedMediaHomeScreen(
    home: SharedMediaHome,
    image: SharedMediaImage,
    modifier: Modifier = Modifier,
    wide: Boolean = true,
    onOpen: (SharedMediaCard) -> Unit,
    onFeaturedChange: (SharedMediaCard) -> Unit = {},
) {
    val grid = rememberLazyGridState()
    LaunchedEffect(home.featured.isEmpty(), home.all.firstOrNull()?.key) {
        if (home.featured.isEmpty()) home.all.firstOrNull()?.let(onFeaturedChange)
    }
    LazyVerticalGrid(
        columns = if (wide) GridCells.Adaptive(168.dp) else GridCells.Fixed(3),
        state = grid,
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = if (wide) 40.dp else 16.dp, end = if (wide) 40.dp else 16.dp,
            bottom = if (wide) 48.dp else 24.dp),
        horizontalArrangement = Arrangement.spacedBy(if (wide) 18.dp else 10.dp),
        verticalArrangement = Arrangement.spacedBy(if (wide) 14.dp else 10.dp),
    ) {
        if (home.featured.isNotEmpty()) {
            item(key = "shared-home-featured", span = { GridItemSpan(maxLineSpan) }) {
                SharedFeatured(home.featured, image, wide, onOpen, onFeaturedChange)
            }
        }
        home.sections.forEach { shelf ->
            item(key = "shared-home-heading-${shelf.key}", span = { GridItemSpan(maxLineSpan) }) {
                Text(shelf.title, color = SharedInk, style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = 8.dp, bottom = 2.dp))
            }
            if (wide) {
                item(key = "shared-home-shelf-${shelf.key}", span = { GridItemSpan(maxLineSpan) }) {
                    LazyRow(horizontalArrangement = Arrangement.spacedBy(16.dp), contentPadding = PaddingValues(vertical = 4.dp)) {
                        items(shelf.items, key = { it.key }) { card ->
                            if (shelf.style == SharedMediaShelfStyle.WIDE) {
                                SharedMediaWideCard(card, image, Modifier.width(340.dp)) { onOpen(card) }
                            } else {
                                SharedMediaPosterCard(card, image, Modifier.width(176.dp)) { onOpen(card) }
                            }
                        }
                    }
                }
            } else if (shelf.style == SharedMediaShelfStyle.POSTERS) {
                items(shelf.items.take(6), key = { "${shelf.key}-${it.key}" }) { card ->
                    SharedMediaPosterCard(card, image) { onOpen(card) }
                }
            } else {
                shelf.items.take(4).chunked(2).forEachIndexed { row, pair ->
                    item(key = "shared-home-wide-${shelf.key}-$row", span = { GridItemSpan(maxLineSpan) }) {
                        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            pair.forEach { card -> SharedMediaWideCard(card, image, Modifier.weight(1f)) { onOpen(card) } }
                            repeat(2 - pair.size) { Spacer(Modifier.weight(1f)) }
                        }
                    }
                }
            }
        }
        if (home.all.isNotEmpty()) {
            item(key = "shared-home-all-heading", span = { GridItemSpan(maxLineSpan) }) {
                Text(home.allTitle, color = SharedInk, style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = 12.dp, bottom = 2.dp))
            }
            items(home.all, key = { "all-${it.key}" }) { card ->
                SharedMediaPosterCard(card, image) { onOpen(card) }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SharedFeatured(
    titles: List<SharedMediaCard>,
    image: SharedMediaImage,
    wide: Boolean,
    onOpen: (SharedMediaCard) -> Unit,
    onFeaturedChange: (SharedMediaCard) -> Unit,
) {
    val pager = rememberPagerState { titles.size }
    LaunchedEffect(pager.settledPage, titles.size) {
        val current = titles[pager.settledPage.coerceIn(0, titles.lastIndex)]
        onFeaturedChange(current)
        if (titles.size > 1) {
            delay(12_000)
            if (!pager.isScrollInProgress) pager.animateScrollToPage((pager.settledPage + 1) % titles.size, animationSpec = tween(900))
        }
    }
    Box(Modifier.fillMaxWidth().height(if (wide) 520.dp else 390.dp)) {
        HorizontalPager(pager, Modifier.fillMaxSize(), key = { titles[it].key }, beyondViewportPageCount = 1) { page ->
            val title = titles[page]
            Box(Modifier.fillMaxSize().clickable { onOpen(title) }) {
                image(heroUrl(title.backdrop ?: title.poster), Modifier.fillMaxSize(), ContentScale.Crop, Alignment.TopCenter, 1f)
                Box(Modifier.fillMaxSize().background(Brush.horizontalGradient(
                    0f to Color.Black.copy(alpha = .12f), .36f to Color.Black.copy(alpha = .82f),
                    .75f to Color.Black.copy(alpha = .34f), 1f to Color.Transparent)))
                Box(Modifier.fillMaxSize().background(Brush.verticalGradient(.48f to Color.Transparent, 1f to Color.Black.copy(alpha = .72f))))
                if (wide) {
                    Row(Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(start = 44.dp, end = 44.dp, bottom = 36.dp),
                        verticalAlignment = Alignment.Bottom) {
                        Column(Modifier.weight(1f).widthIn(max = 600.dp)) {
                            Text(title.title, color = Color.White, style = MaterialTheme.typography.displaySmall,
                                fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis)
                            Spacer(Modifier.height(10.dp))
                            Text(sharedFacts(title), color = Color(0xFFDADADA), style = MaterialTheme.typography.bodyMedium,
                                maxLines = 1, overflow = TextOverflow.Ellipsis)
                            title.overview?.takeIf(String::isNotBlank)?.let {
                                Spacer(Modifier.height(12.dp))
                                Text(it, color = Color(0xFFDADADA), style = MaterialTheme.typography.bodyMedium,
                                    maxLines = 3, overflow = TextOverflow.Ellipsis)
                            }
                        }
                        Spacer(Modifier.width(32.dp))
                        SharedHeroDetailsButton { onOpen(title) }
                    }
                } else {
                    Column(Modifier.align(Alignment.BottomCenter).widthIn(max = 520.dp)
                        .padding(start = 20.dp, end = 20.dp, bottom = 22.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(title.title, color = Color.White, style = MaterialTheme.typography.headlineMedium,
                            fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center)
                        Spacer(Modifier.height(8.dp))
                        Text(sharedFacts(title), color = Color(0xFFDADADA), style = MaterialTheme.typography.bodyMedium,
                            maxLines = 1, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center)
                        title.overview?.takeIf(String::isNotBlank)?.let {
                            Spacer(Modifier.height(8.dp))
                            Text(it, color = Color(0xFFCFCFCF), style = MaterialTheme.typography.bodySmall,
                                maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center)
                        }
                    }
                }
            }
        }
        if (titles.size > 1) Row(Modifier.align(if (wide) Alignment.BottomStart else Alignment.BottomCenter)
            .padding(start = if (wide) 10.dp else 0.dp, bottom = 12.dp), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            repeat(titles.size) { i ->
                Box(Modifier.size(if (i == pager.currentPage) 22.dp else 7.dp, 7.dp).clip(RoundedCornerShape(50))
                    .background(if (i == pager.currentPage) Color.White else Color.White.copy(alpha = .35f)))
            }
        }
    }
}

@Composable
private fun SharedHeroDetailsButton(onClick: () -> Unit) {
    val shape = RoundedCornerShape(50)
    Text("Details", color = Color.White, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold,
        modifier = Modifier.height(52.dp).clip(shape).background(Color.White.copy(alpha = .2f))
            .border(1.dp, Color.White.copy(alpha = .25f), shape).clickable(onClick = onClick)
            .padding(horizontal = 26.dp, vertical = 14.dp))
}

@Composable
fun SharedMediaPosterCard(card: SharedMediaCard, image: SharedMediaImage, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val hovered by interaction.collectIsHoveredAsState()
    val active = focused || hovered
    val scale by animateFloatAsState(if (active) 1.035f else 1f, tween(100), label = "sharedPosterScale")
    val shape = RoundedCornerShape(10.dp)
    Column(Modifier.fillMaxWidth().hoverable(interaction)
        .clickable(interactionSource = interaction, indication = null, onClick = onClick)
        .graphicsLayer { scaleX = scale; scaleY = scale }.then(modifier).padding(top = 7.dp)) {
        Box(Modifier.fillMaxWidth().aspectRatio(2f / 3f).shadow(if (active) 14.dp else 5.dp, shape).clip(shape)
            .background(SharedCard).drawWithContent {
                drawContent()
                if (active) drawRoundRect(Color.White.copy(alpha = .95f), style = Stroke(2.dp.toPx()),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(10.dp.toPx()))
            }) {
            image(card.poster, Modifier.fillMaxSize(), ContentScale.Crop, Alignment.Center, if (card.available) 1f else .62f)
            SharedPosterBadges(card, image, Modifier.matchParentSize())
        }
        Text(card.title, color = if (card.available) SharedInk else SharedDim, style = MaterialTheme.typography.labelLarge,
            minLines = 2, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 6.dp))
    }
}

@Composable
private fun SharedPosterBadges(card: SharedMediaCard, image: SharedMediaImage, modifier: Modifier = Modifier) {
    Box(modifier) {
        card.rank?.let { BadgeText("#$it", Modifier.align(Alignment.TopStart).padding(5.dp)) }
        val quality = sharedQuality(card.quality)
        if (!quality.isNullOrBlank() || !card.network.isNullOrBlank() || !card.networkLogo.isNullOrBlank() || !card.available) {
            val label = if (!card.available) "Not available" else listOfNotNull(quality, card.network).joinToString(" · ")
            if (label.isNotBlank()) BadgeText(label, Modifier.align(Alignment.TopEnd).padding(5.dp))
        }
        card.networkLogo?.takeIf(String::isNotBlank)?.let {
            image(it, Modifier.align(Alignment.TopEnd).padding(top = 30.dp, end = 8.dp).widthIn(max = 54.dp).height(13.dp),
                ContentScale.Fit, Alignment.Center, 1f)
        }
        val foot = listOfNotNull(card.year?.toString(), card.status,
            card.rating?.takeIf { it > 0 }?.let { "★ ${ratingText(it)}" })
        if (foot.isNotEmpty()) Text(foot.joinToString(" · "), color = Color.White, style = MaterialTheme.typography.labelSmall,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.align(Alignment.BottomStart).padding(6.dp).clip(RoundedCornerShape(6.dp))
                .background(Color.Black.copy(alpha = .68f)).padding(horizontal = 5.dp, vertical = 3.dp))
    }
}

@Composable
private fun BadgeText(text: String, modifier: Modifier = Modifier) {
    Text(text, color = Color.White, style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold,
        maxLines = 1, overflow = TextOverflow.Ellipsis,
        modifier = modifier.clip(RoundedCornerShape(6.dp)).background(Color.Black.copy(alpha = .72f)).padding(horizontal = 6.dp, vertical = 4.dp))
}

@Composable
fun SharedMediaWideCard(card: SharedMediaCard, image: SharedMediaImage, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val hovered by interaction.collectIsHoveredAsState()
    val active = focused || hovered
    val scale by animateFloatAsState(if (active) 1.025f else 1f, tween(100), label = "sharedWideScale")
    val shape: Shape = RoundedCornerShape(12.dp)
    Box(Modifier.aspectRatio(16f / 9f).shadow(if (active) 14.dp else 4.dp, shape).clip(shape).background(SharedCard)
        .hoverable(interaction).clickable(interactionSource = interaction, indication = null, onClick = onClick)
        .graphicsLayer { scaleX = scale; scaleY = scale }.then(modifier)
        .drawWithContent {
            drawContent()
            if (active) drawRoundRect(Color.White.copy(alpha = .95f), style = Stroke(2.dp.toPx()),
                cornerRadius = androidx.compose.ui.geometry.CornerRadius(12.dp.toPx()))
        }) {
        image(card.backdrop ?: card.poster, Modifier.fillMaxSize(), ContentScale.Crop, Alignment.Center, if (card.available) 1f else .65f)
        Box(Modifier.fillMaxSize().background(Brush.verticalGradient(.38f to Color.Transparent, 1f to Color.Black.copy(alpha = .84f))))
        SharedPosterBadges(card, image, Modifier.matchParentSize())
        Column(Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(12.dp)) {
            Text(card.title, color = SharedInk, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            val subtitle = listOfNotNull(card.network, card.status, card.year?.toString(), card.rating?.takeIf { it > 0 }?.let { "★ ${ratingText(it)}" })
                .joinToString(" · ")
            if (subtitle.isNotBlank()) Text(subtitle, color = SharedMuted, style = MaterialTheme.typography.labelSmall,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

private val SharedInk = Color(0xFFF4F1ED)
private val SharedMuted = Color(0xFFD0D0D0)
private val SharedDim = Color(0xFFA9A49F)
private val SharedCard = Color(0xFF26231F)

private fun sharedFacts(card: SharedMediaCard): String = listOfNotNull(
    card.rank?.let { "#$it this week" }, card.year?.toString(), card.network, card.status,
    card.rating?.takeIf { it > 0 }?.let { "★ ${ratingText(it)}" }, sharedQuality(card.quality),
).joinToString("  ·  ")

private fun ratingText(value: Double) = ((value * 10.0 + 0.5).toInt() / 10.0).toString()

private fun sharedQuality(rank: Int): String? = when {
    rank >= 500 -> "8K"
    rank >= 400 -> "4K"
    rank >= 200 -> "HD"
    rank >= 100 -> "SD"
    else -> null
}

private fun heroUrl(url: String?): String? = url?.replace("/t/p/w1280/", "/t/p/original/")?.replace("/w1280/", "/original/")
