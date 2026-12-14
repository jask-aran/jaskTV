package app.opentv.ui.vod

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.CloudOff
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.opentv.R
import app.opentv.ui.LayoutClass
import app.opentv.ui.LocalJaskAmbient
import app.opentv.ui.LocalLayoutClass
import app.opentv.ui.SharedFeatured
import app.opentv.ui.SharedMediaCard
import app.opentv.ui.SharedMediaHome
import app.opentv.ui.SharedMediaShelf
import app.opentv.ui.SharedMediaShelfStyle
import app.opentv.ui.VodViewModel.CatalogueHome
import app.opentv.ui.VodViewModel.HomeStyle
import app.opentv.ui.VodViewModel.HomeTitle
import app.opentv.ui.homeBleed
import app.opentv.ui.jaskArtSource
import app.opentv.ui.jaskFocusLift
import app.opentv.ui.jaskWheelScroll
import app.opentv.ui.sharedMediaHome
import app.opentv.ui.showArtwork
import coil.compose.AsyncImage
import kotlinx.coroutines.launch

/** Whose score a home title carries. */
internal val HomeTitle.ratingSource get() =
    if (key.startsWith("movie:") || key.startsWith("show:") || tmdbId != null) TmdbRating else ProviderRating

private fun HomeTitle.sharedCard() = SharedMediaCard(key, title, poster, backdrop, year, rating, overview,
    rank, network, networkLogo, status, quality, available, comingSoon)

@Composable
internal fun rememberHomeFeed(home: CatalogueHome?, onOpen: (HomeTitle) -> Unit,
    afterHero: (LazyGridScope.() -> Unit)? = null): (LazyGridScope.(Int) -> Unit)? {
    if (home == null) return null
    val ambient = LocalJaskAmbient.current
    val viewportHeight = LocalConfiguration.current.screenHeightDp.dp
    val originals = remember(home) { (home.featured + home.sections.flatMap { it.items }).associateBy { it.key } }
    val feed = remember(home) {
        SharedMediaHome(home.featured.map { it.sharedCard() }, home.sections.map { section ->
            SharedMediaShelf(section.key, section.title,
                if (section.style == HomeStyle.WIDE) SharedMediaShelfStyle.WIDE else SharedMediaShelfStyle.POSTERS,
                section.items.map { it.sharedCard() })
        })
    }
    return { columns ->
        sharedMediaHome(feed, wide = columns > 3, viewportHeight, wash = { ambient?.wash ?: JaskPageCanvas },
            onOpen = { onOpen(originals.getValue(it.key)) },
            onFeaturedChange = { ambient?.showArtwork(it.backdrop ?: it.poster) },
            poster = { card, open ->
                val title = originals.getValue(card.key)
                JaskPosterCard(title.title, title.poster, title.facts(), onClick = open)
            },
            badges = { card, center -> HomeBadges(originals.getValue(card.key), center) },
            headerSpace = { Spacer(Modifier.statusBarsPadding().height(64.dp)) }, afterHero = afterHero)
    }
}

@Composable
private fun HomeBadges(title: HomeTitle, center: Boolean, caption: String? = null) {
    JaskHeroBadges(HeroFacts(rank = title.rank.takeIf { caption == null },
        rating = title.rating.takeIf { title.ratingSource == TmdbRating }, quality = qualityBadge(title.quality),
        networkLogo = title.networkLogo, network = title.network, text = listOfNotNull(title.year?.toString(), title.status),
        noSource = !title.available, caption = caption, comingSoon = title.comingSoon), center)
}

/**
 * Search layout: the most relevant hit as the full-bleed hero, hits 2–10 as detailed rows (rank
 * circle, facts, description), then the rest as posters. [hits] null = still searching.
 */
@Composable
internal fun JaskSearchResults(hits: List<HomeTitle>?, emptyText: String, onOpen: (HomeTitle) -> Unit) {
    val padding = app.opentv.ui.LocalJaskContentPadding.current
    when {
        hits == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { androidx.compose.material3.CircularProgressIndicator() }
        hits.isEmpty() -> Box(Modifier.fillMaxSize().padding(padding).padding(32.dp), contentAlignment = Alignment.Center) {
            Text(emptyText, color = Color(0xFFBDBDBD), style = MaterialTheme.typography.bodyLarge)
        }
        else -> {
            app.opentv.ui.JaskAmbientFrom(hits.first().let { it.backdrop ?: it.poster })
            val phone = LocalLayoutClass.current == LayoutClass.PHONE
            val grid = androidx.compose.foundation.lazy.grid.rememberLazyGridState()
            androidx.compose.foundation.lazy.grid.LazyVerticalGrid(
                columns = if (phone) androidx.compose.foundation.lazy.grid.GridCells.Fixed(3) else androidx.compose.foundation.lazy.grid.GridCells.Adaptive(120.dp),
                modifier = Modifier.fillMaxSize().jaskWheelScroll(grid), state = grid,
                contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = padding.calculateBottomPadding() + 8.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                item(key = "top", span = { GridItemSpan(maxLineSpan) }) {
                    val first = hits.first()
                    val ambient = LocalJaskAmbient.current
                    SharedFeatured(listOf(first.sharedCard()), Modifier.homeBleed(16.dp), LocalConfiguration.current.screenHeightDp.dp,
                        wash = { ambient?.wash ?: JaskPageCanvas }, onOpen = { onOpen(first) },
                        badges = { _, center -> HomeBadges(first, center, "Top result") })
                }
                items(hits.drop(1).take(9), key = { "row-" + it.key }, span = { GridItemSpan(maxLineSpan) }) { JaskHitRow(it) { onOpen(it) } }
                if (hits.size > 10) {
                    item(key = "more", span = { GridItemSpan(maxLineSpan) }) {
                        Text("More results", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                            color = Color(0xFFF4F4F4), modifier = Modifier.padding(top = 8.dp))
                    }
                    items(hits.drop(10), key = { "grid-" + it.key }) { t ->
                        JaskPosterCard(t.title, t.poster, t.facts().copy(rank = null)) { onOpen(t) }
                    }
                }
            }
        }
    }
}

/** A detailed search hit: poster with its rank circle, title, facts and description. */
@Composable
private fun JaskHitRow(t: HomeTitle, onClick: () -> Unit) {
    val art = app.opentv.ui.rememberArtBackdrop(t.poster, cells = 16)
    Row(Modifier.fillMaxWidth().jaskFocusLift(1.03f, key = "hit:${t.key}").height(124.dp).clip(RoundedCornerShape(12.dp)).background(Color(0xFF1E1C1B)).clickable(onClick = onClick)) {
        Box(Modifier.fillMaxHeight().aspectRatio(2f / 3f).background(Color(0xFF282522)).then(Modifier.jaskArtSource(art))) {
            AsyncImage(t.poster, null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
            t.rank?.let { rank -> CompositionLocalProvider(app.opentv.ui.LocalJaskBackdrop provides art) {
                PosterFrost(CircleShape, Modifier.align(Alignment.TopStart).padding(5.dp).size(22.dp)) {
                    Text("$rank", color = Color.White, fontWeight = FontWeight.Bold, style = MaterialTheme.typography.labelSmall,
                        modifier = Modifier.align(Alignment.Center))
                }
            } }
        }
        Column(Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 9.dp)) {
            Text(t.title, color = Color(0xFFF6F3EF), style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            Spacer(Modifier.height(4.dp))
            // One plain line, like the cards: year · quality · status · network, then the tagged score.
            JaskFactsLine(listOfNotNull(t.year?.toString(), qualityBadge(t.quality), t.status, t.network), t.rating, t.ratingSource)
            t.overview?.takeIf(String::isNotBlank)?.let {
                Spacer(Modifier.height(6.dp))
                Text(it, color = Color(0xFFB0B0B0), style = MaterialTheme.typography.bodySmall, maxLines = 3, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}


/** Card badges for a home/search title, the same everywhere a [HomeTitle] is drawn. */
internal fun HomeTitle.facts() = PosterFacts(rank = rank, rating = rating, status = status, quality = quality,
    networkLogo = networkLogo, network = network, noSource = !available, comingSoon = comingSoon, ratingSource = ratingSource)

/** Small frosted "not on your sources" mark for wide art and rows. */
@Composable
internal fun UnavailableMark(modifier: Modifier = Modifier, comingSoon: String? = null) {
    Row(modifier.clip(RoundedCornerShape(50)).background(Color(0x99000000)).padding(horizontal = 7.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Icon(if (comingSoon != null) androidx.compose.material.icons.Icons.Outlined.Schedule else androidx.compose.material.icons.Icons.Outlined.CloudOff,
            null, tint = if (comingSoon != null) Color.White else Color(0xFFFFC7BD), modifier = Modifier.size(12.dp))
        Text(comingSoon ?: stringResource(R.string.jask_not_on_sources), color = Color(0xFFF2F2F2), style = MaterialTheme.typography.labelSmall)
    }
}

/**
 * Opens a home/search title: available ones through [open] (the media page); unavailable ones
 * show a frosted preview sheet instead, since there is nothing to play or pick a source from.
 */
@Composable
internal fun rememberHomeOpener(open: suspend (HomeTitle) -> Unit): (HomeTitle) -> Unit {
    var preview by remember { mutableStateOf<HomeTitle?>(null) }
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    preview?.let { t -> UnavailableSheet(t) { preview = null } }
    return { t -> if (!t.available) preview = t else scope.launch { open(t) } }
}

@Composable
private fun UnavailableSheet(t: HomeTitle, onDismiss: () -> Unit) {
    val vm: app.opentv.ui.VodViewModel = androidx.lifecycle.viewmodel.compose.viewModel()
    val finders by vm.hasFinders.collectAsState()
    val play = LocalJaskPlayUrl.current
    // Not on your sources: torrents through a core on this network may still have it (films; shows come later).
    val route = rememberTorrentRoute()
    var found by remember { mutableStateOf<List<app.opentv.torrent.Release>?>(null) }
    LaunchedEffect(t.key) { if (route != null && t.key.startsWith("movie:")) found = runCatching { vm.findReleases(t.title, t.year, t.tmdbId) }.getOrDefault(emptyList()) }
    val template = app.opentv.data.model.Download(mediaKey = "tmdb:${t.tmdbId}", kind = "MOVIE", title = t.title,
        posterUrl = t.poster, tag = null, sourceUrl = "", systemId = 0, createdMillis = 0)
    app.opentv.ui.JaskSheet(onDismiss) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp)) {
            AsyncImage(t.poster, null, contentScale = ContentScale.Crop,
                modifier = Modifier.width(96.dp).aspectRatio(2f / 3f).clip(RoundedCornerShape(8.dp)).background(Color(0xFF282522)))
            Spacer(Modifier.width(14.dp))
            Column(Modifier.weight(1f)) {
                Text(t.title, color = Color.White, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold)
                JaskFactsLine(listOfNotNull(t.year?.toString()), t.rating, t.ratingSource, color = Color(0xFFCFCFCF),
                    style = MaterialTheme.typography.labelLarge)
                Spacer(Modifier.height(8.dp))
                UnavailableMark(comingSoon = t.comingSoon)
                Spacer(Modifier.height(8.dp))
                Text(if (t.comingSoon != null) "Not out on digital yet, so none of your sources has it. Copies sometimes turn up early: the torrents below are checked now."
                    else stringResource(R.string.jask_not_on_sources_body), color = Color(0xFFBDBDBD), style = MaterialTheme.typography.bodySmall)
            }
        }
        t.overview?.takeIf(String::isNotBlank)?.let {
            Text(it, color = Color(0xFFD6D6D6), style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.padding(horizontal = 20.dp, vertical = 10.dp))
        }
        if (t.key.startsWith("movie:")) {
            val best = remember(found) { found?.let { bestForDevice(it, episode = false) } }
            var mode by remember { mutableStateOf(SourceMode.WATCH) }
            Row(Modifier.padding(horizontal = 20.dp, vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                app.opentv.ui.settings.JaskChoicePill("Watch", selected = mode == SourceMode.WATCH) { mode = SourceMode.WATCH }
                app.opentv.ui.settings.JaskChoicePill("Download", selected = mode == SourceMode.DOWNLOAD) { mode = SourceMode.DOWNLOAD }
            }
            SourcesPanel(mode = mode, provider = emptyList(), torrentRoute = route,
                torrents = found?.map { r -> SourceRow(r.name, torrentDetail(r), recommended = if (r == best) recommendReason(r) else null,
                    play = { vm.playableRelease(r)?.let { url -> onDismiss(); play("tmdb:${t.tmdbId}", url, t.title); true } ?: false },
                    download = { vm.downloadRelease(r, template) }) },
                modifier = Modifier.padding(horizontal = 20.dp).padding(bottom = 12.dp))
        }
    }
}
