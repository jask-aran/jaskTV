package app.opentv.account

import android.content.Context
import android.net.Uri
import app.opentv.data.model.Episode
import app.opentv.data.model.Movie
import app.opentv.data.model.Series
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import okhttp3.OkHttpClient
import okhttp3.Request
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

/** The personal media folders scanned and served by the jaskTV server. */
object ServerMediaLibrary {
    @Serializable
    data class File(
        val id: String,
        val kind: String = "movie",
        val tmdb: Long? = null,
        val title: String? = null,
        val year: Int? = null,
        val season: Int? = null,
        val episode: Int? = null,
        val episode_title: String? = null,
        val poster: String? = null,
        val backdrop: String? = null,
        val overview: String? = null,
        val size: Long = 0,
        val guess_title: String = "",
        val guess_year: Int? = null,
        val alt_title: String = "",
        val manual: Boolean = false,
        val added: Long = 0,
        val filename: String? = null,
        /** From TMDB's details on the server: genres and score, and an episode's own name, still and synopsis. */
        val genres: List<String> = emptyList(),
        val rating: Double? = null,
        val ep_title: String? = null,
        val still: String? = null,
        val ep_overview: String? = null,
        /** Opening titles and end credits, [start, end] in seconds, as the server found them (null: none found). */
        val intro: List<Double>? = null,
        val credits: List<Double>? = null,
    ) {
        val isMovie get() = kind == "movie"
        val isEpisode get() = kind == "episode"
        val identified get() = tmdb != null && !title.isNullOrBlank()
        val displayTitle get() = title?.takeIf(String::isNotBlank) ?: guess_title.ifBlank { alt_title.ifBlank { "Unknown title" } }
        val displayFilename get() = filename?.takeIf(String::isNotBlank) ?: if (season != null && episode != null) {
            "$displayTitle · S$season E$episode"
        } else displayTitle
    }

    @Serializable private data class Listing(val files: List<File> = emptyList())

    /** One title in the personal library; show entries contain all of their episode files. */
    data class Title(
        val key: String,
        val isMovie: Boolean,
        val tmdbId: Long?,
        val title: String,
        val year: Int?,
        val poster: String?,
        val backdrop: String?,
        val overview: String?,
        val added: Long,
        val files: List<File>,
        val genres: List<String> = emptyList(),
        val rating: Double? = null,
    )

    private val json = Json { ignoreUnknownKeys = true }
    private val http = OkHttpClient.Builder().connectTimeout(2, TimeUnit.SECONDS).readTimeout(8, TimeUnit.SECONDS).build()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val refreshMutex = Mutex()
    private val _files = MutableStateFlow<List<File>>(emptyList())
    val files: StateFlow<List<File>> = _files.asStateFlow()
    private val _savedTitles = MutableStateFlow<Set<String>>(emptySet())
    val savedTitles: StateFlow<Set<String>> = _savedTitles.asStateFlow()

    fun isSavedTitleKey(key: String): Boolean =
        Regex("(movie|show)\\|tmdb\\|[1-9][0-9]*").matches(key)

    @Synchronized fun setSavedTitle(key: String, saved: Boolean) {
        if (!isSavedTitleKey(key)) return
        val updated = if (saved) _savedTitles.value + key else _savedTitles.value - key
        _savedTitles.value = updated
        prefs?.edit()?.putStringSet("watchlist", updated)?.apply()
    }
    @Volatile private var prefs: android.content.SharedPreferences? = null
    @Volatile private var lastFetch = 0L

    fun init(context: Context) {
        if (prefs != null) return
        val p = context.applicationContext.getSharedPreferences("jask_server_media", Context.MODE_PRIVATE)
        prefs = p
        _savedTitles.value = p.getStringSet("watchlist", emptySet()).orEmpty().toSet()
        p.getString("files", null)?.let { cached ->
            _files.value = runCatching { json.decodeFromString<Listing>(cached).files }.getOrDefault(emptyList())
        }
        scope.launch {
            CoreDirectory.available.collect { endpoints ->
                if (endpoints.any { "library" in it.capabilities }) refresh(force = true)
            }
        }
        scope.launch { refresh() }
    }

    /** Refreshes on entry and when a server appears; a failed request leaves the last on-disk listing visible. */
    suspend fun refresh(force: Boolean = false) = withContext(Dispatchers.IO) {
        refreshMutex.withLock {
            if (!force && System.currentTimeMillis() - lastFetch < 30_000) return@withLock
            val server = CoreDirectory.endpoint("library") ?: return@withLock
            val result = runCatching {
                http.newCall(Request.Builder().url("${server.base}/media")
                    .header("Authorization", "Bearer ${server.secret}").build()).execute().use { response ->
                    if (!response.isSuccessful) return@use null
                    json.decodeFromString<Listing>(response.body?.string().orEmpty())
                }
            }.getOrNull() ?: return@withLock
            _files.value = result.files
            lastFetch = System.currentTimeMillis()
            prefs?.edit()?.putString("files", json.encodeToString(Listing.serializer(), result))?.putString("server", server.id)?.apply()
        }
    }

    fun titles(files: List<File> = _files.value, movie: Boolean): List<Title> {
        val matching = files.filter { it.isMovie == movie }
        return matching.groupBy { f ->
            if (f.tmdb != null) "tmdb:${f.tmdb}" else "name:${normalize(f.displayTitle)}"
        }.map { (key, copies) ->
            val newest = copies.maxByOrNull { it.added } ?: copies.first()
            Title(key, movie, newest.tmdb, newest.displayTitle, newest.year ?: newest.guess_year, newest.poster,
                newest.backdrop, newest.overview, copies.maxOf { it.added }, copies.sortedByDescending { it.added },
                newest.genres, newest.rating)
        }.sortedByDescending { it.added }
    }

    fun unmatched(files: List<File> = _files.value): List<File> = files.filterNot(File::identified).sortedByDescending { it.added }

    fun movieFiles(tmdbId: Long, files: List<File> = _files.value): List<File> =
        files.filter { it.isMovie && it.tmdb == tmdbId }.sortedByDescending { it.added }

    fun episodeFiles(tmdbId: Long, season: Int, episode: Int, files: List<File> = _files.value): List<File> =
        files.filter { it.isEpisode && it.tmdb == tmdbId && it.season == season && it.episode == episode }
            .sortedByDescending { it.added }

    fun episodes(tmdbId: Long, files: List<File> = _files.value): List<Episode> =
        files.filter { it.isEpisode && it.tmdb == tmdbId && it.season != null && it.episode != null }
            .groupBy { it.season to it.episode }.values.mapNotNull { copies ->
                val f = copies.maxByOrNull { it.added } ?: return@mapNotNull null
                asEpisode(f, tmdbId)
            }.sortedWith(compareBy({ it.season }, { it.episodeNumber }))

    fun movie(title: Title): Movie? = title.files.firstOrNull()?.let { asMovie(title, it) }

    fun movieById(id: Long): Movie? {
        val title = titles(movie = true).firstOrNull { virtualId("movie:${it.key}") == id } ?: return null
        return movie(title)
    }

    fun series(title: Title): Series? = title.files.firstOrNull()?.let { asSeries(title, it) }

    fun seriesById(id: Long): Series? {
        val title = titles(movie = false).firstOrNull { virtualId("show:${it.key}") == id } ?: return null
        return series(title)
    }

    fun isLibrarySeries(series: Series) = series.sourceId == 0L && series.seriesId.startsWith("server:")

    fun playUrl(file: File): String? {
        val server = CoreDirectory.available.value.firstOrNull { "library" in it.capabilities } ?: return null
        return "${server.base}/s/${server.secret}/media/${file.id}/${Uri.encode(file.displayTitle)}"
    }

    /** The library file a server stream URL plays (its id is the path segment after /media/), for skip intro. */
    fun fileForUrl(url: String): File? {
        val id = Regex("/media/([^/?#]+)/").find(url)?.groupValues?.get(1) ?: return null
        return _files.value.firstOrNull { it.id == id }
    }

    fun playableEpisode(ep: Episode, tmdbId: Long): File? = episodeFiles(tmdbId, ep.season, ep.episodeNumber).firstOrNull()

    private fun asMovie(title: Title, file: File): Movie = Movie(
        id = virtualId("movie:${title.key}"), sourceId = 0, streamId = file.id,
        name = title.title + (title.year?.let { " ($it)" } ?: ""), categoryId = null, posterUrl = title.poster,
        rating = null, year = title.year, plot = title.overview, durationSeconds = null, containerExtension = null,
        streamUrl = playUrl(file).orEmpty(), backdropUrl = title.backdrop, tmdbId = title.tmdbId?.toString(),
        favourite = "movie|tmdb|${title.tmdbId}" in savedTitles.value,
    )

    private fun asSeries(title: Title, file: File): Series = Series(
        id = virtualId("show:${title.key}"), sourceId = 0, seriesId = "server:${title.tmdbId ?: normalize(title.title)}",
        name = title.title + (title.year?.let { " ($it)" } ?: ""), categoryId = null, posterUrl = title.poster,
        rating = null, year = title.year, plot = title.overview, addedMillis = title.added,
        backdropUrl = title.backdrop, tmdbId = title.tmdbId?.toString(),
        favourite = "show|tmdb|${title.tmdbId}" in savedTitles.value,
    )

    private fun asEpisode(file: File, tmdbId: Long): Episode = Episode(
        id = virtualId("episode:${file.id}"), sourceId = 0, seriesId = "server:$tmdbId", episodeId = file.id,
        season = file.season ?: 1, episodeNumber = file.episode ?: 1,
        // TMDB's episode name, synopsis and still when the server has them.
        title = file.ep_title?.takeIf(String::isNotBlank) ?: file.episode_title?.takeIf(String::isNotBlank) ?: "Episode ${file.episode ?: 1}",
        plot = file.ep_overview, durationSeconds = null, stillUrl = file.still, streamUrl = playUrl(file).orEmpty(),
    )

    private fun virtualId(key: String): Long {
        val digest = MessageDigest.getInstance("SHA-256").digest(key.toByteArray())
        var value = 0L
        for (i in 0 until 7) value = (value shl 8) or (digest[i].toLong() and 0xff)
        return -value.coerceAtLeast(1L)
    }

    private fun normalize(value: String) = value.trim().lowercase().replace(Regex("\\s+"), " ")
}
