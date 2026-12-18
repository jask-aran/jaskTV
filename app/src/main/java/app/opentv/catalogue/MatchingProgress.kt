package app.opentv.catalogue

import app.opentv.account.sync.LanCatalogue
import app.opentv.core.StatusBus
import app.opentv.data.repo.CatalogRepository

/**
 * What the two TMDB matchers ([CanonicalMovieWorker], [CanonicalShowWorker]) share: a real count for the sync
 * indicator ("1,240 of 38,000 checked"), and asking nearby devices for the matches they already have before
 * looking anything up (see [fromNearby]), so only titles no device has matched go to TMDB.
 */
internal object MatchingProgress {
    @Volatile private var askedNearbyAt = 0L

    /**
     * Asks linked devices for their TMDB matches. Only a request that reached a device starts the 2-minute wait
     * before asking again; with nobody linked yet (a fresh app whose link is still coming up) the next batch asks
     * again, and a device linking resets the wait ([deviceLinked]).
     */
    suspend fun fromNearby(graph: app.opentv.core.ServiceLocator.Graph) {
        if (System.currentTimeMillis() - askedNearbyAt < 2 * 60_000) return
        val fill = CatalogRepository.fromNearby ?: return
        var reached = false
        for (source in graph.sourceRepository.enabled()) if (runCatching { fill(source, LanCatalogue.TMDB) }.getOrDefault(false)) reached = true
        if (reached) askedNearbyAt = System.currentTimeMillis()
    }

    /**
     * With a core that matches answering: copies its matches (only what's new since the last copy) and returns true,
     * so the caller does no matching of its own. False: no such core; match here.
     */
    suspend fun copyFromCore(graph: app.opentv.core.ServiceLocator.Graph): Boolean {
        // A core answers, or one builds the account's table somewhere (its snapshot is in the account): copy, don't match.
        val core = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { app.opentv.account.CoreDirectory.endpoint("tmdb") }
        if (core == null && !app.opentv.account.AccountShared.builderActive()) return false
        val fill = CatalogRepository.fromNearby ?: return false
        for (source in graph.sourceRepository.enabled()) runCatching { fill(source, LanCatalogue.TMDB) }
        return true
    }

    /** A device of this account just linked on this network: ask it now rather than waiting. */
    fun deviceLinked(context: android.content.Context) {
        askedNearbyAt = 0L
        CanonicalMovieWorker.enqueue(context)
        CanonicalShowWorker.enqueue(context)
    }

    /** Film entries on enabled playlists, using the same inventory and evidence rules as the worker. */
    fun movies(graph: app.opentv.core.ServiceLocator.Graph): MatchingCounts? = count(graph, """
        SELECT COUNT(*), COUNT(l.sourceId), COUNT(l.tmdbId)
        FROM movies m LEFT JOIN movie_identity_matches l ON l.sourceId = m.sourceId AND l.streamId = m.streamId
            AND (l.manual = 1 OR l.evidence = m.name || char(31) || IFNULL(m.year, '') || char(31) || IFNULL(m.tmdbId, ''))
        WHERE EXISTS (SELECT 1 FROM sources s WHERE s.id = m.sourceId AND s.enabled = 1)
            AND (NOT EXISTS (SELECT 1 FROM movie_inventory_snapshots snap WHERE snap.sourceId = m.sourceId)
                OR EXISTS (SELECT 1 FROM movie_inventory_snapshots snap JOIN movie_inventory_assets present
                    ON present.sourceId = snap.sourceId AND present.generation = snap.generation
                    WHERE snap.sourceId = m.sourceId AND present.streamId = m.streamId))""")

    /** Distinct provider show hints, including rejected hints which have already been checked. */
    fun shows(graph: app.opentv.core.ServiceLocator.Graph): MatchingCounts? = count(graph, """
        SELECT COUNT(*), COUNT(c.tmdbId), COUNT(CASE WHEN c.validated = 1 THEN 1 END)
        FROM (SELECT DISTINCT CAST(tmdbId AS INTEGER) AS id FROM series WHERE trim(tmdbId) != ''
            AND trim(tmdbId) NOT GLOB '*[^0-9]*' AND CAST(tmdbId AS INTEGER) BETWEEN 1 AND 2147483647) t
        LEFT JOIN canonical_shows c ON c.tmdbId = t.id""")

    private fun count(graph: app.opentv.core.ServiceLocator.Graph, sql: String): MatchingCounts? = runCatching {
        graph.database.openHelper.readableDatabase.query(sql).use { c ->
            if (c.moveToFirst()) MatchingCounts(c.getInt(0), c.getInt(1), c.getInt(2)) else null
        }
    }.getOrNull()

    fun report(id: String, counts: MatchingCounts?) {
        if (counts == null || counts.total == 0) return
        val detail = "%,d of %,d checked".format(counts.checked, counts.total)
        val rate = counts.matchRate?.let { " · $it% matched" }.orEmpty()
        StatusBus.update(id, detail = detail + rate, progress = counts.progress)
    }

    fun summary(counts: MatchingCounts, title: String): String {
        if (counts.total == 0) return "No $title to check"
        val check = if (counts.pending == 0) "All %,d checked".format(counts.total)
            else "%,d of %,d checked".format(counts.checked, counts.total)
        val rate = counts.matchRate?.let { " · $it% matched" }.orEmpty()
        return check + rate
    }

    /**
     * Whether matched titles waiting to be written should go in now. Each write makes Room re-run the queries behind
     * whatever is on screen (a browse grid's page, the home's shelves), so matching writes every few seconds rather than
     * every few titles: the page the user is browsing isn't reloaded under them several times a second.
     */
    fun due(waiting: Int, lastWrite: Long): Boolean =
        waiting >= 1500 || (waiting > 0 && System.currentTimeMillis() - lastWrite >= 6_000)
}
