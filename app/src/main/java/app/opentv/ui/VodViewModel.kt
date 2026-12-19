/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.ui

import kotlinx.coroutines.flow.first

import app.opentv.account.CoreDirectory
import app.opentv.account.ServerMediaLibrary
import app.opentv.data.repo.providerBrowseKey
import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import androidx.paging.cachedIn
import androidx.paging.map
import app.opentv.catalogue.tmdbHint
import app.opentv.catalogue.TmdbRankings
import app.opentv.catalogue.RankedTitle
import app.opentv.catalogue.CanonicalShow
import app.opentv.catalogue.ShowMatching
import app.opentv.catalogue.CanonicalShowResolver
import app.opentv.catalogue.MovieMatching
import app.opentv.ui.vod.cleanShowTitle
import app.opentv.data.repo.VodBrowseRepository
import app.opentv.data.repo.VodBrowseFilter
import app.opentv.data.repo.VodCategoryKey
import app.opentv.data.repo.providerBrowseKey
import app.opentv.catalogue.CatalogueSort
import app.opentv.catalogue.identityEvidence
import app.opentv.catalogue.withCanonical
import app.opentv.R
import app.opentv.core.AppText
import app.opentv.core.ServiceLocator
import app.opentv.core.StatusBus
import app.opentv.core.SyncPause
import app.opentv.data.repo.browsePaging
import app.opentv.data.model.Category
import app.opentv.data.model.Download
import app.opentv.data.model.Movie
import app.opentv.data.model.PlaybackPosition
import app.opentv.data.model.Series
import app.opentv.data.model.Source
import app.opentv.data.model.StremioStream
import app.opentv.data.model.StreamKind
import app.opentv.data.parser.displayTitle
import app.opentv.data.parser.VodTitleCleaner
import app.opentv.data.repo.MovieVariantGroup
import app.opentv.data.repo.PersonTitle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.mapLatest
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

class VodViewModel(app: Application) : AndroidViewModel(app) {
    private val graph = ServiceLocator.get(app)
    private val settings = graph.settings
    val metadataConfigured get() = settings.tmdbApiKey.value.isNotBlank()
    private val canonical = graph.database.canonicalMovies()
    private val cataloguePrefs = app.getSharedPreferences("jask_catalogue", android.content.Context.MODE_PRIVATE)
    data class MovieOptions(val languages: Set<String> = emptySet(), val includeUnknown: Boolean = true,
        val sort: CatalogueSort = CatalogueSort.TITLE)
    val movieOptions = MutableStateFlow(MovieOptions(
        cataloguePrefs.getStringSet("languages", emptySet())!!.toSet(),
        cataloguePrefs.getBoolean("unknown", true),
        runCatching { CatalogueSort.valueOf(cataloguePrefs.getString("sort", "TITLE")!!) }
            .getOrDefault(CatalogueSort.TITLE)))
    /**
     * Browsing scope, set from the account popover: false = only titles on an enabled source;
     * true = the TMDB lists in full, with titles we can't play marked unavailable.
     */
    val showUnavailable = MutableStateFlow(cataloguePrefs.getBoolean("unavailable", false))
    fun setShowUnavailable(show: Boolean) {
        cataloguePrefs.edit().putBoolean("unavailable", show).apply()
        showUnavailable.value = show
    }
    val catalogueLanguages = canonical.languages().stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())
    fun applyMovieOptions(options: MovieOptions) {
        cataloguePrefs.edit().putStringSet("languages", options.languages).putBoolean("unknown", options.includeUnknown)
            .putString("sort", options.sort.name).apply()
        movieOptions.value = options
    }
    suspend fun canonicalMovie(id: Long): Movie? {
        val raw = graph.database.movies().byId(id) ?: return null
        val link = canonical.match(raw.sourceId, raw.streamId) ?: return raw
        if (!link.manual && link.evidence != raw.identityEvidence()) return raw
        return link.tmdbId?.let { canonical.title(it) }?.let { raw.withCanonical(it) } ?: raw
    }
    suspend fun rawMovieName(id: Long): String = graph.database.movies().byId(id)?.name.orEmpty()
    suspend fun canonicalVersions(id: Long): List<Movie> {
        val raw = graph.database.movies().byId(id) ?: return emptyList()
        val link = canonical.match(raw.sourceId, raw.streamId) ?: return emptyList()
        if (!link.manual && link.evidence != raw.identityEvidence()) return emptyList()
        val title = link.tmdbId?.let { canonical.title(it) } ?: return emptyList()
        return canonical.versions(title.tmdbId).map { it.withCanonical(title) }
    }

    /** Provider copies matched to the same TMDB film as a server-library title. */
    suspend fun movieVersionsForTmdb(tmdbId: Long): List<Movie> {
        val id = tmdbId.takeIf { it in 1..Int.MAX_VALUE.toLong() }?.toInt() ?: return emptyList()
        val title = canonical.title(id)
        return canonical.versions(id).map { movie -> title?.let(movie::withCanonical) ?: movie }
    }

    /** One card in the Continue Watching shelf — a movie or episode with somewhere left to go. */
    data class ResumeItem(
        val mediaKey: String,
        val title: String,
        val posterUrl: String?,
        val streamUrl: String,
        val progress: Float,
        val sourceId: Long,
    )

    @OptIn(ExperimentalCoroutinesApi::class)
    val continueWatching: StateFlow<List<ResumeItem>> =
        settings.activeProfileId
            .flatMapLatest { pid -> graph.playbackPositions.observeRecent(pid) }
            .mapLatest { positions -> positions.filter { it.hasMeaningfulProgress && !it.isFinished }.mapNotNull { resolveResume(it) } }
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    private suspend fun resolveResume(pos: PlaybackPosition): ResumeItem? {
        val parts = pos.mediaKey.split(":", limit = 2)
        if (parts.size != 2) return null
        val id = parts[1].toLongOrNull() ?: return null
        val progress =
            if (pos.durationMillis > 0) (pos.positionMillis.toFloat() / pos.durationMillis).coerceIn(0f, 1f) else 0f
        return when (parts[0]) {
            "movie" -> graph.catalogRepository.movie(id)?.let {
                ResumeItem(pos.mediaKey, it.displayTitle, it.posterUrl, it.streamUrl, progress, it.sourceId)
            }
            "ep" -> graph.catalogRepository.episode(id)?.let {
                // "Show · S1E1 · Episode" reads cleanly; the raw provider title
                // ("A+ - Show - S01E01 - Episode") doesn't fit a card.
                val show = graph.catalogRepository.seriesByProviderId(it.sourceId, it.seriesId)
                val episodeTitle = app.opentv.ui.vod.cleanEpisodeTitle(app.opentv.data.parser.episodeDisplayTitle(it.title, show?.name), it.episodeNumber)
                ResumeItem(
                    pos.mediaKey,
                    listOfNotNull(
                        show?.let { s -> VodTitleCleaner.clean(s.name).replace(Regex("\\s*\\(\\d{4}\\)$"), "") },
                        "S${it.season} E${it.episodeNumber}",
                        episodeTitle.takeIf { t -> t.isNotBlank() },
                    ).joinToString(" · "),
                    it.stillUrl,
                    it.streamUrl,
                    progress,
                    it.sourceId,
                )
            }
            else -> null
        }
    }

    private val movieCategory = MutableStateFlow<String?>(null)
    private val seriesCategory = MutableStateFlow<String?>(null)
    val selectedMovieCategory = movieCategory.asStateFlow()
    val selectedSeriesCategory = seriesCategory.asStateFlow()
    private val browseRepository = VodBrowseRepository(graph.database.movies(), graph.database.series())

    /** Provider filter for Movies/Shows. null = every source. Surfaced only when there's >1 source. */
    private val vodSource = MutableStateFlow(cataloguePrefs.getLong("source", -1L).takeIf { it > 0 })
    val selectedVodSource = vodSource.asStateFlow()

    /** Providers, so Movies/Shows can offer a source filter (shown only when there's more than one). */
    val sources: StateFlow<List<Source>> =
        graph.sourceRepository.observeAll()
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    // The category token includes its provider even when browsing "All sources".
    val movieCategories: StateFlow<List<Category>> =
        combine(
            graph.catalogRepository.observeCategories(StreamKind.MOVIE),
            selectedVodSource,
        ) { raw, sourceId -> if (sourceId == null) raw else raw.filter { it.sourceId == sourceId } }
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    val seriesCategories: StateFlow<List<Category>> =
        combine(
            graph.catalogRepository.observeCategories(StreamKind.SERIES),
            selectedVodSource,
        ) { raw, sourceId -> if (sourceId == null) raw else raw.filter { it.sourceId == sourceId } }
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    private val browseInput = MutableStateFlow("")
    val browseQuery = browseInput.asStateFlow()
    fun setBrowseQuery(text: String) { browseInput.value = text }

    @OptIn(FlowPreview::class)
    private val settledBrowseQuery = browseInput.map { it.trim() }.debounce(200).distinctUntilChanged()

    @OptIn(ExperimentalCoroutinesApi::class)
    val canonicalMoviePages = combine(selectedVodSource, settledBrowseQuery, movieOptions) { source, query, options ->
        Triple(source, query, options)
    }.flatMapLatest { (source, query, options) ->
        androidx.paging.Pager(browsePaging()) {
            canonical.browse(source, query, options.languages.sorted().joinToString("", transform = { "|$it|" }),
                options.includeUnknown, options.sort.name)
        }.flow
    }.cachedIn(viewModelScope)

    @OptIn(ExperimentalCoroutinesApi::class)
    val moviePages = combine(selectedVodSource, movieCategory, settledBrowseQuery) { source, token, query ->
        VodBrowseFilter(source, token?.let(VodCategoryKey::fromToken)
            ?.takeIf { source == null || it.sourceId == source }, query)
    }.distinctUntilChanged().flatMapLatest(browseRepository::movies).cachedIn(viewModelScope)

    @OptIn(ExperimentalCoroutinesApi::class)
    val seriesPages = combine(selectedVodSource, seriesCategory, settledBrowseQuery) { source, token, query ->
        VodBrowseFilter(source, token?.let(VodCategoryKey::fromToken)
            ?.takeIf { source == null || it.sourceId == source }, query)
    }.distinctUntilChanged().flatMapLatest(browseRepository::groupedSeries)
        .map { page -> page.map { group ->
            val show = group.primary.tmdbHint()?.let { canonicalShows.validated(it) }
            ShowCard(group.copy(primary = show?.let(group.primary::withCanonical) ?: group.primary), show)
        } }
        .cachedIn(viewModelScope)

    private val canonicalShows = graph.database.canonicalShows()

    /** A Shows grid card: the provider group, with TMDB metadata when its hint was validated. */
    data class ShowCard(val group: app.opentv.data.repo.SeriesBrowseGroup, val show: CanonicalShow?)

    /** Validated TMDB metadata (network, status) for a show page; null when unknown. */
    suspend fun canonicalShow(series: Series): CanonicalShow? = series.tmdbHint()?.let { canonicalShows.validated(it) }

    // ---- Movies/Shows home: TMDB rankings limited to titles available here --------------------

    data class HomeTitle(val key: String, val title: String, val poster: String?, val backdrop: String?, val year: Int?,
        val rating: Double?, val language: String?, val overview: String?, val rank: Int? = null,
        val movieId: Long? = null, val groupKey: String? = null, val variantCount: Int = 1,
        val network: String? = null, val status: String? = null, val networkLogo: String? = null, val quality: Int = 0,
        val tmdbId: Int? = null,
        /** False when no enabled source has it (only listed with [showUnavailable]). */
        val available: Boolean = true,
        /** TMDB's release date ("2026-07-17"): a film's first release anywhere, cinemas included. */
        val releaseDate: String? = null,
        /** A recent film's first digital or disc release, when TMDB knows one; [digitalChecked]: it was asked. */
        val digitalDate: String? = null, val digitalChecked: Boolean = false) {
        /**
         * Why no source has it, when it's simply not out yet (else null: "Not on your sources"):
         *  - "Coming 16 Dec": not released anywhere yet (TMDB's release date is ahead);
         *  - "In cinemas" (or "Digital 5 Jan"): released in cinemas, no digital or disc release yet.
         * Copies can still turn up around those dates.
         */
        val comingSoon: String? get() {
            if (available) return null
            val today = java.time.LocalDate.now()
            fun parse(d: String?) = d?.let { runCatching { java.time.LocalDate.parse(it) }.getOrNull() }
            fun day(d: java.time.LocalDate) = d.format(java.time.format.DateTimeFormatter.ofPattern(if (d.year == today.year) "d MMM" else "d MMM yyyy"))
            val released = parse(releaseDate) ?: return null
            if (released.isAfter(today)) return "Coming " + day(released)
            if (!digitalChecked) return null
            val digital = parse(digitalDate)
            return when {
                digital == null -> "In cinemas"
                digital.isAfter(today) -> "Digital " + day(digital)
                else -> null
            }
        }
    }
    enum class HomeStyle { POSTERS, WIDE }
    data class HomeSection(val key: String, val title: String, val style: HomeStyle, val items: List<HomeTitle>)
    data class CatalogueHome(val featured: List<HomeTitle>, val sections: List<HomeSection>)

    private val rankings = TmdbRankings(graph.httpClient, settings, java.io.File(getApplication<Application>().filesDir, "rankings"))

    /** Bumped when the home's own shows have been detailed (network logo, status), to rebuild it. */
    private val showDetailed = MutableStateFlow(0)
    private val showResolver = CanonicalShowResolver(graph.httpClient, settings, urgent = true)
    private val detailing = java.util.Collections.synchronizedSet(HashSet<Int>())

    /**
     * The background worker details shows in no particular order, so the home's own (trending,
     * airing, popular) are fetched here first: network logo and status, a few at a time.
     */
    private fun detailHomeShows(shows: List<CanonicalShow>) {
        val due = shows.filter { (it.networkLogo == null || it.status == null) && detailing.add(it.tmdbId) }
        if (due.isEmpty() || !metadataConfigured) return
        viewModelScope.launch(kotlinx.coroutines.Dispatchers.IO) {
            val done = due.chunked(6).flatMap { batch ->
                batch.map { show -> async { runCatching { showResolver.detail(show) }.getOrNull() } }.awaitAll().filterNotNull()
            }
            if (done.isNotEmpty()) { runCatching { canonicalShows.putAll(done) }; showDetailed.value++ }
        }
    }

    private fun rankingLists(kind: TmdbRankings.Kind) = kotlinx.coroutines.flow.flow {
        rankings.cached(kind)?.let { emit(it) }
        rankings.lists(kind)?.let { emit(it) }
    }

    /** Cached rankings first (instant), then refreshed ones when the cache is older than six hours. */
    @OptIn(ExperimentalCoroutinesApi::class)
    val movieHome: StateFlow<CatalogueHome?> = combine(rankingLists(TmdbRankings.Kind.MOVIES), showUnavailable) { l, all -> l to all }
        .mapLatest { (lists, all) -> buildMovieHome(lists, all) }
        .distinctUntilChanged().stateIn(viewModelScope, SharingStarted.Lazily, null)

    @OptIn(ExperimentalCoroutinesApi::class)
    val showHome: StateFlow<CatalogueHome?> = combine(rankingLists(TmdbRankings.Kind.SHOWS), showUnavailable, showDetailed) { l, all, _ -> l to all }
        .mapLatest { (lists, all) -> buildShowHome(lists, all) }
        .distinctUntilChanged().stateIn(viewModelScope, SharingStarted.Lazily, null)

    /** A ranked title no source has, shown greyed with [HomeTitle.available] false. */
    private fun unavailable(prefix: String, r: RankedTitle) = HomeTitle("$prefix:${r.id}", r.title, r.poster, r.backdrop, r.year,
        r.rating, r.language, r.overview, tmdbId = r.id, available = false, releaseDate = r.releaseDate,
        digitalDate = r.digitalDate, digitalChecked = r.digitalChecked)

    private fun arrange(lists: Map<String, List<RankedTitle>>, local: Map<Int, HomeTitle>,
        newTitle: String, kindTitle: String, missing: ((RankedTitle) -> HomeTitle)? = null): CatalogueHome {
        val used = HashSet<String>()
        fun pick(list: String, count: Int, need: (HomeTitle) -> Boolean = { true }) = lists[list].orEmpty()
            .mapNotNull { local[it.id] ?: missing?.invoke(it) }.distinctBy { it.key }.withIndex()
            .map { (i, t) -> if (list == TmdbRankings.TRENDING) t.copy(rank = i + 1) else t }
            .filter { it.key !in used && need(it) }.take(count).also { picked -> used += picked.map { it.key } }
        val featured = pick(TmdbRankings.TRENDING, 5) { it.backdrop != null }
        val sections = listOf(
            HomeSection("trending", "Trending this week", HomeStyle.POSTERS, pick(TmdbRankings.TRENDING, 15)),
            HomeSection("new", newTitle, HomeStyle.WIDE, pick(TmdbRankings.NEW, 10) { it.backdrop != null }),
            HomeSection("popular", "Popular", HomeStyle.POSTERS, pick(TmdbRankings.POPULAR, 15)),
        ).filter { it.items.isNotEmpty() }
        return CatalogueHome(featured, sections)
    }

    private suspend fun buildMovieHome(lists: Map<String, List<RankedTitle>>, all: Boolean): CatalogueHome {
        val ids = lists.values.flatten().map { it.id }.distinct()
        val local = ids.chunked(500).flatMap { canonical.availableByIds(it) }.associate { card ->
            val t = card.title
            t.tmdbId to HomeTitle("movie:${t.tmdbId}", t.title, t.posterUrl, t.backdropUrl, t.year, t.rating, t.originalLanguage,
                t.synopsis, movieId = card.movieId, quality = card.bestQuality)
        }
        return arrange(lists, local, "New releases", "All movies", if (all) ({ unavailable("movie", it) }) else null)
    }

    private suspend fun buildShowHome(lists: Map<String, List<RankedTitle>>, all: Boolean): CatalogueHome {
        val ranked = lists.values.flatten().distinctBy { it.id }.associateBy { it.id }
        val ids = ranked.keys.toList()
        val groups = ids.chunked(500).flatMap { graph.database.series().groupsForHints(it) }
            .associateBy { it.primary.tmdbId!!.trim().toInt() }
        val known = ids.chunked(500).flatMap { canonicalShows.byIds(it) }.associateBy { it.tmdbId }
        val checked = mutableListOf<CanonicalShow>()
        val local = groups.mapNotNull { (id, group) ->
            val item = ranked[id] ?: return@mapNotNull null
            val show = known[id] ?: run {
                // Same name check as CanonicalShowWorker, using the list entry instead of a detail request.
                val ok = ShowMatching.accepts(group.names.orEmpty().split(',').map(String::trim),
                    group.primary.year, item.title, item.originalTitle, item.year)
                CanonicalShow(id, ok, item.title.takeIf { ok }, item.originalTitle.takeIf { ok && it.isNotBlank() },
                    item.year.takeIf { ok }, item.language.takeIf { ok }, item.poster.takeIf { ok }, item.backdrop.takeIf { ok },
                    item.overview.takeIf { ok }, null, item.rating.takeIf { ok }, null, System.currentTimeMillis()).also { checked += it }
            }
            if (!show.validated) return@mapNotNull null
            id to HomeTitle("show:$id", show.title ?: item.title, show.posterUrl ?: item.poster, show.backdropUrl ?: item.backdrop,
                show.year, show.rating ?: item.rating, show.originalLanguage, show.synopsis ?: item.overview,
                groupKey = group.groupKey, variantCount = group.variantCount, network = show.network, status = show.statusLabel,
                networkLogo = show.networkLogo, quality = group.bestQuality)
        }.toMap()
        if (checked.isNotEmpty()) runCatching { canonicalShows.putAll(checked) }
        // Home titles come first in the lists: detail those (logo, status) before the rest.
        val homeIds = lists.values.flatMap { it.take(30) }.map { it.id }.toSet()
        detailHomeShows((known.values + checked).filter { it.validated && it.tmdbId in homeIds && it.tmdbId in groups })
        return arrange(lists, local, "Airing now", "All shows", if (all) ({ unavailable("show", it) }) else null)
    }

    // ---- Search: ranked hits for the Movies/Shows search layout ------------------------------

    /** 0 exact title, 1 starts with, 2 a word starts with, 3 contains, 4 matched only via a provider alias. */
    private fun matchTier(title: String, query: String): Int {
        val t = MovieMatching.titleKey(title)
        val q = MovieMatching.titleKey(query)
        return when {
            q.isEmpty() -> 4
            t == q -> 0
            t.startsWith(q) -> 1
            t.split(' ').any { it.startsWith(q) } || t.contains(" $q") -> 2
            t.contains(q) -> 3
            else -> 4
        }
    }

    // Titles matched to TMDB first (a known film or show), by how fully the title matches; titles only the provider
    // names (no TMDB match: often a mislabelled or adult item) after them, however exactly their name matches.
    private fun rankHits(hits: List<HomeTitle>, query: String, trending: Set<Int>): List<HomeTitle> =
        hits.sortedWith(compareBy<HomeTitle>({ if (it.tmdbId == null) 1 else 0 }, { matchTier(it.title, query) }, { if (it.tmdbId in trending) 0 else 1 })
            .thenByDescending { it.rating ?: 0.0 }.thenBy { it.title.lowercase() })
            .mapIndexed { i, t -> t.copy(rank = i + 1) }

    private fun trendingIds(kind: TmdbRankings.Kind) = rankings.cached(kind)?.values?.flatten()?.map { it.id }?.toSet().orEmpty()

    /** Movie search hits, most relevant first (rank = position). Empty when there is no query. */
    @OptIn(ExperimentalCoroutinesApi::class)
    val movieSearch: StateFlow<List<HomeTitle>?> = combine(selectedVodSource, settledBrowseQuery, movieOptions) { source, query, options -> Triple(source, query, options) }
        .flatMapLatest { (source, query, options) ->
            if (query.isBlank()) kotlinx.coroutines.flow.flowOf(null)
            else combine(canonical.search(source, query, options.languages.sorted().joinToString("", transform = { "|$it|" }), options.includeUnknown),
                canonical.searchUnmatched(source, query)) { cards, raw ->
                    val matched = cards.map { card -> val t = card.title
                        HomeTitle("movie:${t.tmdbId}", t.title, t.posterUrl, t.backdropUrl, t.year, t.rating, t.originalLanguage, t.synopsis,
                            movieId = card.movieId, quality = card.bestQuality, tmdbId = t.tmdbId)
                    }
                    // Not matched to TMDB yet: the provider's own name and art, one card per cleaned name and year.
                    val unmatched = raw.distinctBy { it.displayTitle.lowercase() to it.year }.map { m ->
                        HomeTitle("raw:${m.id}", m.displayTitle, m.posterUrl, m.backdropUrl, m.year, m.rating, null, m.plot,
                            movieId = m.id, quality = m.browseQualityRank)
                    }
                    rankHits(matched + unmatched, query, trendingIds(TmdbRankings.Kind.MOVIES))
                }
        }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    @OptIn(ExperimentalCoroutinesApi::class)
    val showSearch: StateFlow<List<HomeTitle>?> = combine(selectedVodSource, settledBrowseQuery) { source, query -> source to query }
        .mapLatest { (source, query) ->
            if (query.isBlank()) null
            else rankHits(graph.database.series().searchGroups(source, query).map { group ->
                val show = group.primary.tmdbHint()?.let { canonicalShows.validated(it) }
                val s = show?.let(group.primary::withCanonical) ?: group.primary
                HomeTitle(group.groupKey, cleanShowTitle(s.name), s.posterUrl, s.backdropUrl, s.year, s.rating,
                    show?.originalLanguage, s.plot, groupKey = group.groupKey, variantCount = group.variantCount,
                    network = show?.network, status = show?.statusLabel, networkLogo = show?.networkLogo, quality = group.bestQuality,
                    tmdbId = show?.tmdbId)
            }.distinctBy { it.key }, query, trendingIds(TmdbRankings.Kind.SHOWS))
        }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /** Opens what a home card points at, choosing the version the same way the grid does. */
    suspend fun openHomeMovie(title: HomeTitle): Movie? = title.movieId?.let { id ->
        // A search hit not matched to TMDB is one provider movie: open it as it is.
        if (title.key.startsWith("raw:")) graph.database.movies().byId(id) else defaultMovieVersion(canonicalVersions(id))
    }
    suspend fun openHomeShow(title: HomeTitle): Series? = title.groupKey?.let { key ->
        defaultSeriesVersion(seriesBrowseVariants(key))?.let { withCanonicalShow(it) }
    }

    /** Watchlist state of a home title (its default version, as opening it would pick). */
    suspend fun homeOnWatchlist(title: HomeTitle): Boolean =
        if (title.movieId != null) openHomeMovie(title)?.let { movieWatchlisted(it) } == true
        else openHomeShow(title)?.let { seriesWatchlisted(it) } == true

    suspend fun toggleHomeWatchlist(title: HomeTitle) {
        if (title.movieId != null) openHomeMovie(title)?.let { changeMovieWatchlist(it) }
        else openHomeShow(title)?.let { changeSeriesWatchlist(it) }
    }

    /** TMDB title/art for a show whose provider hint was validated; the provider row otherwise. */
    suspend fun withCanonicalShow(series: Series): Series =
        series.tmdbHint()?.let { canonicalShows.validated(it) }?.let(series::withCanonical) ?: series

    fun selectMovieCategory(id: String?) { movieCategory.value = id }

    fun selectSeriesCategory(id: String?) { seriesCategory.value = id }

    /** On-demand variants for a selected card; never invoked once per browse row. */
    suspend fun movieBrowseVariants(groupKey: String): List<Movie> = browseRepository.variants(
        groupKey, VodBrowseFilter(selectedVodSource.value,
            movieCategory.value?.let(VodCategoryKey::fromToken)),
    )

    suspend fun seriesBrowseVariants(groupKey: String) = graph.database.series().browseVariants(groupKey, selectedVodSource.value)

    @OptIn(ExperimentalCoroutinesApi::class)
    fun seriesPositions(series: Series): kotlinx.coroutines.flow.Flow<List<PlaybackPosition>> {
        if (ServerMediaLibrary.isLibrarySeries(series)) {
            val tmdbId = series.tmdbId?.toLongOrNull() ?: return flowOf(emptyList())
            return settings.activeProfileId.flatMapLatest { profile ->
                ServerMediaLibrary.files.flatMapLatest { files ->
                    val keys = ServerMediaLibrary.episodes(tmdbId, files).map { "ep:${it.id}" }.toSet()
                    graph.playbackPositions.observeRecent(profile).map { rows -> rows.filter { it.mediaKey in keys } }
                }
            }
        }
        return settings.activeProfileId.flatMapLatest { graph.playbackPositions.observeSeries(it, series.sourceId, series.seriesId) }
    }

    private val seasonPosterCache = java.util.concurrent.ConcurrentHashMap<Long, Map<Int, String>>()
    suspend fun seasonPosters(series: Series): Map<Int, String> =
        seasonPosterCache[series.id] ?: graph.catalogRepository.seasonPosters(series).also { seasonPosterCache[series.id] = it }

    /** Every provider version of this show (all sources), for the detail page's Source control. */
    suspend fun seriesVersions(series: Series): List<Series> =
        (if (ServerMediaLibrary.isLibrarySeries(series)) {
            val id = series.tmdbId?.toLongOrNull()
            if (id != null && id in 1..Int.MAX_VALUE.toLong()) graph.database.series().browseVariants("tv-hint:${id.toInt()}", null)
            else emptyList()
        } else graph.database.series().browseVariants(series.providerBrowseKey(), null))
            .ifEmpty { listOf(series) }

    /**
     * Which version a tap opens: the one you were watching, then the provider chosen in filters,
     * then the highest quality inferred from the provider's title, then provider order.
     */
    suspend fun defaultMovieVersion(versions: List<Movie>): Movie? {
        if (versions.isEmpty()) return null
        versions.mapNotNull { v -> resumePosition("movie:${v.id}")?.takeIf { it.hasMeaningfulProgress }?.let { v to it } }
            .maxByOrNull { it.second.updatedAtMillis }?.takeUnless { it.second.isFinished }?.let { return it.first }
        val pool = selectedVodSource.value?.let { s -> versions.filter { it.sourceId == s } }?.ifEmpty { null } ?: versions
        val names = pool.associate { it.id to rawMovieName(it.id) }
        return pool.maxWithOrNull(compareBy<Movie> { languageFit(names[it.id].orEmpty()) }
            .thenBy { app.opentv.data.parser.MovieBrowseKey.from(names[it.id].orEmpty(), it.year).qualityRank }) ?: pool.first()
    }

    suspend fun defaultSeriesVersion(versions: List<Series>): Series? {
        if (versions.isEmpty()) return null
        versions.mapNotNull { v -> seriesPositions(v).first().filter { it.hasMeaningfulProgress }
            .maxOfOrNull { it.updatedAtMillis }?.let { v to it } }
            .maxByOrNull { it.second }?.let { return it.first }
        val pool = selectedVodSource.value?.let { s -> versions.filter { it.sourceId == s } }?.ifEmpty { null } ?: versions
        return pool.maxByOrNull { languageFit(it.name) } ?: pool.first()
    }

    /**
     * Inferred from the provider's name tags only ("(DE)", "EN -", "|FR|"): 2 = tagged with the
     * device language, 1 = no language tag, 0 = tagged with another language.
     */
    private fun languageFit(name: String): Int {
        val device = java.util.Locale.getDefault().language.uppercase(java.util.Locale.ROOT)
        val tags = LANGUAGE_TAG.findAll(name).map { it.groupValues.drop(1).first(String::isNotEmpty).uppercase(java.util.Locale.ROOT) }
            .filter { it in KNOWN_LANGUAGE_TAGS }.toList()
        return when { tags.isEmpty() -> 1; device in tags || (device == "EN" && tags.any { it == "UK" || it == "US" }) -> 2; else -> 0 }
    }

    /** True when at least one Stremio add-on is configured — gates the "add-on sources" button. */
    val hasAddons: StateFlow<Boolean> =
        settings.stremioAddons
            .map { it.isNotEmpty() }
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), settings.stremioAddons.value.isNotEmpty())

    /**
     * The streams the configured add-ons offer for [movie], resolved through the user's TMDB key for
     * the IMDb id. Empty when there's no key, no add-ons, no IMDb match, or nothing came back. Each
     * add-on is queried independently so one failing doesn't sink the rest.
     */
    suspend fun addonStreams(movie: Movie): List<StremioStream> {
        val addons = settings.stremioAddons.value
        if (addons.isEmpty()) return emptyList()
        val imdb = graph.catalogRepository.imdbIdFor(movie) ?: return emptyList()
        return withContext(Dispatchers.IO) {
            addons.flatMap { addon ->
                runCatching { graph.stremioClient.streams(addon.manifestUrl, addon.name, "movie", imdb) }
                    .getOrDefault(emptyList())
            }
        }
    }

    /** Whether anything can find other copies: a Stremio add-on, or Prowlarr. */
    val hasFinders: StateFlow<Boolean> = combine(settings.stremioAddons, settings.prowlarrUrl, settings.prowlarrKey,
        CoreDirectory.available) { addons, url, key, cores ->
        addons.isNotEmpty() || (url.isNotBlank() && key.isNotBlank()) || cores.any { "stremio" in it.capabilities }
    }.stateIn(viewModelScope, SharingStarted.Eagerly, false)

    /**
     * Copies of a film outside the provider: add-on streams (direct, or torrents) and Prowlarr's torrents. Torrents
     * are offered only with a TorrServer set. [imdbId] is looked up from TMDB when not given.
     */
    suspend fun findReleases(title: String, year: Int?, tmdbId: Int?, imdbId: String? = null): List<app.opentv.torrent.Release> {
        val imdb = imdbId ?: graph.catalogRepository.imdbIdFor(title, year, tmdbId, movie = true)
        return withContext(Dispatchers.IO) {
            graph.releases.find(app.opentv.torrent.ReleaseQuery(title, year, imdb),
                // A full jasktv-core answering: its torrent search (its Prowlarr) and streams (its TorrServer), as an add-on.
                listOfNotNull(CoreDirectory.endpoint("stremio")?.let { it.name to it.addonManifest }) +
                    settings.stremioAddons.value.map { it.name to it.manifestUrl },
                settings.prowlarrUrl.value, settings.prowlarrKey.value, torrents = settings.torrServerUrl.value.isNotBlank())
        }
    }

    suspend fun imdbIdFor(movie: Movie): String? = graph.catalogRepository.imdbIdFor(movie)

    /** Copies of one episode outside the provider (add-ons, and core's Prowlarr through its TorrServer). */
    suspend fun findEpisodeReleases(series: Series, season: Int, episode: Int): List<app.opentv.torrent.Release> {
        val imdb = graph.catalogRepository.imdbIdFor(series)
        return withContext(Dispatchers.IO) {
            graph.releases.find(app.opentv.torrent.ReleaseQuery(series.name, series.year, imdb, season, episode),
                listOfNotNull(CoreDirectory.endpoint("stremio")?.let { it.name to it.addonManifest }) +
                    settings.stremioAddons.value.map { it.name to it.manifestUrl },
                settings.prowlarrUrl.value, settings.prowlarrKey.value, torrents = settings.torrServerUrl.value.isNotBlank())
        }
    }

    /** The core torrents come through, by name ("jasktv-core on DESKTOP"); null when none is on this network. */
    fun torrentRoute(): String? = CoreDirectory.available.value.firstOrNull { "stremio" in it.capabilities }?.name

    /** Which of [refs] are on your sources: "m:<tmdb>"/"t:<tmdb>" → the local film or show id. */
    suspend fun onYourSources(refs: List<app.opentv.catalogue.TitleRef>): Map<String, Long> {
        val movies = refs.filter { it.movie }.map { it.tmdbId }.distinct()
        val shows = refs.filterNot { it.movie }.map { it.tmdbId }.distinct()
        val m = movies.chunked(500).flatMap { canonical.availableByIds(it) }.associate { "m:${it.title.tmdbId}" to it.movieId }
        val s = shows.chunked(500).flatMap { graph.database.series().groupsForHints(it) }
            .mapNotNull { g -> g.primary.tmdbId?.trim()?.toIntOrNull()?.let { "t:$it" to g.primary.id } }.toMap()
        return m + s
    }

    /** Saves [template] from [url] (one episode's file inside a torrent pack, through core). */
    suspend fun downloadUrl(url: String, template: Download): String = downloadProvider(template.copy(sourceUrl = url))

    /** The Download sheet's "Save to" says core, and a core with storage is here. */
    private fun toCore() = app.opentv.account.CoreLibrary.destination.value == app.opentv.account.CoreLibrary.Destination.CORE &&
        app.opentv.account.CoreLibrary.core() != null

    /** Queues several downloads (a season, a show): they go one at a time. */
    suspend fun downloadAll(downloads: List<Download>): String {
        if (downloads.isEmpty()) return "Nothing to download"
        if (toCore()) { downloads.forEach { app.opentv.account.CoreLibrary.add(it) }
            return "Saving ${downloads.size} episodes to ${app.opentv.account.CoreLibrary.core()?.name}, one at a time" }
        var last: app.opentv.data.repo.DownloadRepository.Start? = null
        for (d in downloads) { last = graph.downloadRepository.enqueue(d); if (last is app.opentv.data.repo.DownloadRepository.Start.NoSpace) break }
        return if (last is app.opentv.data.repo.DownloadRepository.Start.NoSpace) "Not enough space on this device for all of them"
            else "Downloading ${downloads.size} episodes, one at a time"
    }

    /** Saves a provider copy to this device. Returns what to tell the user. */
    /** Downloads to this device, whatever the Save to choice says (the server-backed Sources list has its own Server action). */
    suspend fun downloadToPhone(download: Download): String = when (graph.downloadRepository.enqueue(download)) {
        is app.opentv.data.repo.DownloadRepository.Start.NoSpace -> "Not enough space on this device"
        app.opentv.data.repo.DownloadRepository.Start.Queued -> "Queued: ${download.title}"
        else -> "Downloading ${download.title}"
    }

    suspend fun downloadProvider(download: Download): String =
        if (toCore()) app.opentv.account.CoreLibrary.add(download) else when (graph.downloadRepository.enqueue(download)) {
            is app.opentv.data.repo.DownloadRepository.Start.NoSpace -> "Not enough space on this device"
            app.opentv.data.repo.DownloadRepository.Start.Queued -> "Queued: ${download.title}"
            else -> "Downloading ${download.title}"
        }

    /**
     * Saves [release] to this device as [template] (its key, title, poster): the copy's stream (a torrent through
     * core's TorrServer, read start to end) goes to Android's download manager like a provider film. Returns what
     * to tell the user.
     */
    suspend fun downloadRelease(release: app.opentv.torrent.Release, template: Download): String {
        val url = playableRelease(release) ?: return "Couldn't start that copy (is the jaskTV server at home running?)"
        if (toCore()) return app.opentv.account.CoreLibrary.add(template.copy(sourceUrl = url), release.summary.substringBefore(" · "))
        return when (val r = graph.downloadRepository.enqueue(template.copy(sourceUrl = url, tag = release.summary.substringBefore(" · ")))) {
            is app.opentv.data.repo.DownloadRepository.Start.NoSpace -> "Not enough space on this device"
            app.opentv.data.repo.DownloadRepository.Start.Queued -> "Queued: ${template.title}"
            else -> "Downloading ${template.title}"
        }
    }

    /** The address the player opens for [release] (a TorrServer stream for a torrent), or null. */
    suspend fun playableRelease(release: app.opentv.torrent.Release): String? =
        withContext(Dispatchers.IO) { graph.releases.playable(release, settings.torrServerUrl.value) }

    /** Switch the Movies/Shows provider filter; category selections reset since they differ per source. */
    fun selectVodSource(sourceId: Long?) {
        if (selectedVodSource.value == sourceId) return
        movieCategory.value = null
        seriesCategory.value = null
        vodSource.value = sourceId
        cataloguePrefs.edit().putLong("source", sourceId ?: -1L).apply()
    }


    /**
     * Whether any films / series are on disk: null until the first answer. The tabs only claim
     * "no films" on a confirmed false — reading the empty initial state as "nothing here" is what
     * showed "no movies" right after an update, while a busy database was still answering.
     */
    val hasMovies: StateFlow<Boolean?> = graph.catalogRepository.observeHasMovies()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)
    val hasSeries: StateFlow<Boolean?> = graph.catalogRepository.observeHasSeries()
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /** Titles per category, for the phone category sheet (read on open). */
    suspend fun movieCategoryCounts(): Map<String, Int> =
        graph.database.movies().browseCategoryCounts(selectedVodSource.value)
            .associate { VodCategoryKey(it.sourceId, it.categoryId).token to it.count }
    suspend fun seriesCategoryCounts(): Map<String, Int> =
        graph.database.series().browseCategoryCounts(selectedVodSource.value)
            .associate { VodCategoryKey(it.sourceId, it.categoryId).token to it.count }

    // Movies + series load on demand — the first time the user opens Movies or Shows — rather than
    // up front at login. A provider's 40,000-title VOD list is exactly what makes a first sync
    // crawl, and most sessions only ever watch live TV. Loaded once per app run.
    private val _vodLoading = MutableStateFlow(false)
    val vodLoading: StateFlow<Boolean> = _vodLoading.asStateFlow()

    @Volatile private var vodRequested = false
    private val vodSyncMutex = Mutex()
    private val _vodFailed = MutableStateFlow(false)
    val vodFailed = _vodFailed.asStateFlow()

    /** How long a fetched VOD catalogue is trusted before a warm launch re-syncs it. */
    private val VOD_TTL_MILLIS = 12L * 60 * 60 * 1000  // 12 hours

    fun ensureVodLoaded() {
        // Once per launch, not on every visit to Movies or Shows: each start re-read the library and kept matching busy.
        if (vodRequested) return
        app.opentv.catalogue.CanonicalMovieWorker.enqueue(getApplication())
        app.opentv.catalogue.CanonicalShowWorker.enqueue(getApplication())
        if (SyncPause.isPaused(getApplication())) return
        vodRequested = true
        vodJob = viewModelScope.launch { syncVodIfStale(force = false) }
    }

    /**
     * Force a fresh download of the movies/series catalogue, ignoring the freshness cache. Wired
     * to the pull-to-refresh / refresh action so the user always has a way to pull new titles in
     * before the TTL lapses.
     */
    fun refreshVod() {
        vodRequested = true
        vodJob = viewModelScope.launch { syncVodIfStale(force = true) }
    }

    private var vodJob: kotlinx.coroutines.Job? = null

    init {
        // Pause syncing stops a provider download already under way (a partial import retries on resume).
        viewModelScope.launch {
            var first = true
            SyncPause.paused.collect { paused ->
                if (paused) vodJob?.cancel() else if (!first) { vodRequested = false; ensureVodLoaded() }
                first = false
            }
        }
    }

    private suspend fun syncVodIfStale(force: Boolean) = vodSyncMutex.withLock {
        val now = System.currentTimeMillis()

        // Warm-launch fast path. The catalogue is persisted in Room, so once it has been fetched
        // there is no reason to re-download and re-upsert a 40k-title list on every launch — that
        // was both the multi-minute "Loading movies & shows…" and the bandwidth hog that starved
        // the live preview into buffering. Reuse the local catalogue only when every enabled
        // content kind has rows; movies alone must not mask a missing Shows catalogue.
        if (!force) {
            val haveCatalogue = runCatching {
                (!settings.moviesEnabled.value || graph.catalogRepository.movieCount() > 0) &&
                    (!settings.seriesEnabled.value || graph.catalogRepository.seriesCount() > 0)
            }.getOrDefault(false)
            val last = settings.vodSyncedAtMillis
            val fresh = last > 0 && now - last < VOD_TTL_MILLIS
            if (haveCatalogue && fresh) {
                return@withLock
            }
        }

        _vodLoading.value = true
        _vodFailed.value = false
        val synced = try {
            StatusBus.during("vod", AppText.get(R.string.msg_loading_vod), StatusBus.Origin.PROVIDER) {
                var complete = true
                for (source in graph.sourceRepository.enabled()) {
                    StatusBus.update("vod", detail = source.name)
                    if (!graph.catalogRepository.syncVod(source, now)) complete = false
                }
                complete
            }
        } finally {
            _vodLoading.value = false
        }
        _vodFailed.value = !synced
        // An automatic attempt stays latched even on failure. Navigation must not start
        // another full provider import; the explicit Retry/Refresh action remains available.
        vodRequested = true
        // A partial import must never suppress retries for the next twelve hours.
        if (synced) settings.vodSyncedAtMillis = now
        app.opentv.catalogue.CanonicalMovieWorker.enqueue(getApplication())
        app.opentv.catalogue.CanonicalShowWorker.enqueue(getApplication())
    }

    // ---- VOD search (shared by the unified search screen) --------------------------------------
    private val vodSearchInput = MutableStateFlow("")

    fun setVodSearchQuery(text: String) { vodSearchInput.value = text }

    @OptIn(ExperimentalCoroutinesApi::class, FlowPreview::class)
    val movieResults: StateFlow<List<Movie>> =
        vodSearchInput.map { it.trim() }.debounce(200).distinctUntilChanged()
            .flatMapLatest { q ->
                if (q.length < 2) flowOf(emptyList()) else canonical.search(null, q).mapLatest { cards ->
                    val assets = graph.database.movies().byIds(cards.map { it.movieId }).associateBy { it.id }
                    cards.mapNotNull { card -> assets[card.movieId]?.withCanonical(card.title) }
                }
            }
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    @OptIn(ExperimentalCoroutinesApi::class, FlowPreview::class)
    val seriesResults: StateFlow<List<Series>> =
        vodSearchInput.map { it.trim() }.debounce(200).distinctUntilChanged()
            .flatMapLatest { q ->
                if (q.length < 2) flowOf(emptyList()) else graph.catalogRepository.searchSeries(q).map { shows -> shows.distinctBy { it.providerBrowseKey() } }
            }
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    private suspend fun movieWatchlistVersions(movie: Movie): List<Movie> =
        movie.tmdbId?.toLongOrNull()?.let { movieVersionsForTmdb(it) }.orEmpty()
            .ifEmpty { canonicalVersions(movie.id) }.ifEmpty { listOf(graph.database.movies().byId(movie.id) ?: movie) }

    suspend fun movieWatchlisted(movie: Movie): Boolean =
        "movie|tmdb|${movie.tmdbId}" in ServerMediaLibrary.savedTitles.value ||
            movieWatchlistVersions(movie).any { it.favourite }

    fun toggleMovieFavourite(movie: Movie) {
        viewModelScope.launch { changeMovieWatchlist(movie) }
    }

    private suspend fun changeMovieWatchlist(movie: Movie) {
        val copies = movieWatchlistVersions(movie).filter { it.id > 0 }
        val key = "movie|tmdb|${movie.tmdbId}"
        val saved = key in ServerMediaLibrary.savedTitles.value || copies.any { it.favourite }
        if (saved) {
            ServerMediaLibrary.setSavedTitle(key, false)
            copies.filter { it.favourite }.forEach { graph.catalogRepository.setMovieFavourite(it.id, false) }
        } else if (copies.isNotEmpty()) {
            val copy = copies.firstOrNull { it.id == movie.id } ?: copies.first()
            graph.catalogRepository.setMovieFavourite(copy.id, true)
        } else {
            ServerMediaLibrary.setSavedTitle(key, true)
        }
    }

    /**
     * Episodes are fetched on demand rather than during catalogue sync.
     *
     * Pulling every episode of every series up front is what makes a first sync take twenty
     * minutes on a large provider, and most of it is never looked at.
     */
    fun loadEpisodes(series: Series) {
        if (ServerMediaLibrary.isLibrarySeries(series)) return
        viewModelScope.launch {
            val source = graph.sourceRepository.byId(series.sourceId) ?: return@launch
            graph.catalogRepository.ensureEpisodes(source, series.seriesId)
        }
    }

    fun episodes(series: Series) = if (ServerMediaLibrary.isLibrarySeries(series)) {
        val tmdbId = series.tmdbId?.toLongOrNull()
        if (tmdbId == null) flowOf(emptyList())
        else ServerMediaLibrary.files.map { ServerMediaLibrary.episodes(tmdbId, it) }
    } else graph.catalogRepository.observeEpisodes(series.sourceId, series.seriesId)

    /** [series]'s episodes, asked of its provider first if not stored yet: Sources lists the same episode in every copy. */
    suspend fun episodesOf(series: Series): List<app.opentv.data.model.Episode> {
        graph.sourceRepository.byId(series.sourceId)?.let { runCatching { graph.catalogRepository.ensureEpisodes(it, series.seriesId) } }
        return graph.catalogRepository.observeEpisodes(series.sourceId, series.seriesId).first()
    }

    /** For the series detail screen: look the series up by row id. */
    fun seriesById(id: Long): kotlinx.coroutines.flow.Flow<Series?> =
        kotlinx.coroutines.flow.flow { emit(graph.catalogRepository.series(id) ?: ServerMediaLibrary.seriesById(id)) }

    /** An always-empty episode flow, so the detail screen has something before a series loads. */
    val noEpisodes: kotlinx.coroutines.flow.Flow<List<app.opentv.data.model.Episode>> =
        kotlinx.coroutines.flow.flowOf(emptyList())

    suspend fun movieById(id: Long): Movie? = graph.catalogRepository.movie(id) ?: ServerMediaLibrary.movieById(id)

    // ---- Detail screens -------------------------------------------------------------------------
    // Thin wrappers over the repository's detail feeds. The screens drive them from `produceState`
    // keyed on the id, so each detail instance owns its own state and a "More like this" hop to
    // another title loads cleanly without two screens fighting over one shared StateFlow.

    /** Loads a movie, lazily enriching backdrop/cast/genre on first open. See CatalogRepository.movieDetail. */
    suspend fun movieDetail(id: Long): Movie? {
        val versions = canonicalVersions(id)
        return versions.firstOrNull { it.id == id } ?: graph.catalogRepository.movieDetail(id) ?: ServerMediaLibrary.movieById(id)
    }

    /**
     * The provider's own detail call; canonical titles don't store cast or director, the provider row may.
     * A film matched to the catalogue is only read, not saved: saving fills in the row's year and TMDB id, which
     * changes its identity evidence and so unlinks it from the catalogue. The next visit then found no versions
     * ("Sources" lost its count) and fell back to the provider's raw name, year and all.
     */
    suspend fun movieCredits(id: Long): Movie? {
        if (canonicalVersions(id).isEmpty()) return graph.catalogRepository.movieDetail(id)
        val raw = graph.database.movies().byId(id) ?: return null
        if (raw.cast != null && raw.director != null) return raw
        val source = graph.database.sources().byId(raw.sourceId)?.takeIf { it.kind == app.opentv.data.model.SourceKind.XTREAM } ?: return raw
        val info = runCatching { graph.xtreamApi.movieInfo(source, raw.streamId) }.getOrNull() ?: return raw
        return raw.copy(cast = raw.cast ?: info.cast, director = raw.director ?: info.director)
    }

    /** Loads a series, lazily enriching backdrop/cast/genre on first open. See CatalogRepository.seriesDetail. */
    suspend fun seriesDetail(id: Long): Series? = graph.catalogRepository.seriesDetail(id)?.let { withCanonicalShow(it) }
        ?: ServerMediaLibrary.seriesById(id)

    /**
     * "More like this" for the movie detail screen. Catalogue (TMDB-matched) movies: other matched
     * titles you have that share the most TMDB genres, best rated first; otherwise the provider's
     * genre/category match.
     */
    suspend fun moreLikeThis(movie: Movie): List<Movie> = withContext(Dispatchers.IO) {
        val title = canonical.match(movie.sourceId, movie.streamId)?.tmdbId?.let { canonical.title(it) }
        val genres = title?.genres?.split(',')?.map(String::trim)?.filter(String::isNotEmpty).orEmpty()
        if (title == null || genres.isEmpty()) return@withContext graph.catalogRepository.moreLikeThis(movie)
        val shared = genres.take(3).flatMap { canonical.idsWithGenre(title.tmdbId, it, 150) }.groupingBy { it }.eachCount()
        val ranked = shared.entries.sortedByDescending { it.value }.map { it.key }.take(80)
        val available = canonical.availableByIds(ranked).associateBy { it.title.tmdbId }
        ranked.mapNotNull { available[it] }.take(20).mapNotNull { card ->
            canonical.versions(card.title.tmdbId).firstOrNull()?.withCanonical(card.title)
        }
    }

    /** "More like this" for the series detail screen. */
    suspend fun moreLikeThisSeries(series: Series): List<Series> =
        graph.catalogRepository.moreLikeThisSeries(series)

    /** Every library title (movies + series) featuring a person — the Person screen's grid. */
    suspend fun titlesWithPerson(name: String): List<PersonTitle> =
        graph.catalogRepository.titlesWithPerson(name)

    /** The active profile's saved resume position for a movie/episode, or null — drives Resume vs Watch now. */
    suspend fun resumePosition(mediaKey: String): PlaybackPosition? =
        graph.playbackPositions.get(settings.activeProfileId.value, mediaKey)

    /** Collapses quality variants of a movie list for a browse grid. See CatalogRepository.collapseVariants. */
    fun collapseVariants(movies: List<Movie>): List<MovieVariantGroup> =
        graph.catalogRepository.collapseVariants(movies)

    /** Star / un-star a whole series. Wraps the series DAO through the shared database — no data-layer change. */
    suspend fun seriesWatchlisted(series: Series): Boolean =
        "show|tmdb|${series.tmdbId}" in ServerMediaLibrary.savedTitles.value ||
            seriesVersions(series).any { it.favourite }

    fun toggleSeriesFavourite(series: Series) {
        viewModelScope.launch { changeSeriesWatchlist(series) }
    }

    private suspend fun changeSeriesWatchlist(series: Series) {
        val copies = seriesVersions(series).filter { it.id > 0 }.map { graph.database.series().byId(it.id) ?: it }
        val key = "show|tmdb|${series.tmdbId}"
        val saved = key in ServerMediaLibrary.savedTitles.value || copies.any { it.favourite }
        if (saved) {
            ServerMediaLibrary.setSavedTitle(key, false)
            copies.filter { it.favourite }.forEach { graph.database.series().setFavourite(it.id, false) }
        } else if (copies.isNotEmpty()) {
            val copy = copies.firstOrNull { it.id == series.id } ?: copies.first()
            graph.database.series().setFavourite(copy.id, true)
        } else {
            ServerMediaLibrary.setSavedTitle(key, true)
        }
    }

    /** The user-agent to play a movie/episode with (per source). */
    suspend fun userAgentForSource(sourceId: Long): String =
        graph.sourceRepository.byId(sourceId)?.userAgent ?: "OpenTV/0.1 (Android)"
}

private val LANGUAGE_TAG = Regex("""\(([A-Za-z]{2})\)|^([A-Za-z]{2})\s*[-|:]|\|([A-Za-z]{2})\|""")
private val KNOWN_LANGUAGE_TAGS = setOf("EN", "UK", "US", "DE", "FR", "ES", "IT", "NL", "PT", "PL", "TR", "AR", "RU", "SE", "SV", "NO", "DK", "DA", "FI",
    "GR", "EL", "HU", "CZ", "CS", "RO", "BG", "HR", "SR", "AL", "IN", "HI", "JP", "JA", "KR", "KO", "CN", "ZH", "TH", "VI", "IR", "FA", "LAT", "MX", "BR")
