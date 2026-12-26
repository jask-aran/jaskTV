package app.opentv.desktop

import kotlinx.serialization.json.*
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.net.URLEncoder
import java.util.concurrent.TimeUnit

/** One of your own files on the jaskTV server, playable by its URL. */
data class OwnedFile(val label: String, val season: Int?, val episode: Int?, val url: String, val id: String = "",
    val name: String? = null, val still: String? = null, val overview: String? = null,
    /** Opening titles and end credits, in seconds, as the server found them (null: none found, or not looked yet). */
    val intro: Skip? = null, val credits: Skip? = null) {
    /** The key playback positions are saved under. */
    val mediaKey get() = "own:$id"
}

/**
 * Your own media from the jaskTV server on this PC, with its access secret (JASKTV_CORE_SECRET, else read from the
 * server's own folder: JASKTV_SERVER_DIR, or jaskTV-build\core). The phone's ServerMediaLibrary does the same over the network.
 */
object ServerMedia {
    val BASE: String get() = "http://127.0.0.1:7000" + secret()?.let { "/s/$it" }.orEmpty()
    private fun secret(): String? = System.getenv("JASKTV_CORE_SECRET")?.ifBlank { null } ?: runCatching {
        val dir = System.getenv("JASKTV_SERVER_DIR")?.ifBlank { null } ?: (System.getProperty("user.home") + "/jaskTV-build/core")
        (Json.parseToJsonElement(java.io.File(dir, "jasktv-core-state.json").readText()).jsonObject["access_secret"] as? JsonPrimitive)?.contentOrNull
    }.getOrNull()
    private data class File(
        val id: String, val kind: String = "movie", val tmdb: Long? = null, val title: String? = null, val year: Int? = null,
        val season: Int? = null, val episode: Int? = null, val poster: String? = null, val backdrop: String? = null,
        val overview: String? = null, val guess_title: String = "", val added: Long = 0, val filename: String? = null,
        val genres: List<String> = emptyList(), val rating: Double? = null,
        val epTitle: String? = null, val still: String? = null, val epOverview: String? = null,
        val intro: Skip? = null, val credits: Skip? = null,
    )
    private fun JsonObject.str(k: String) = (this[k] as? JsonPrimitive)?.takeIf { it.isString }?.content
    private fun JsonObject.long(k: String) = (this[k] as? JsonPrimitive)?.longOrNull
    private fun parse(o: JsonObject) = File(o.str("id") ?: "", o.str("kind") ?: "movie", o.long("tmdb"), o.str("title"), o.long("year")?.toInt(),
        o.long("season")?.toInt(), o.long("episode")?.toInt(), o.str("poster"), o.str("backdrop"), o.str("overview"),
        o.str("guess_title") ?: "", o.long("added") ?: 0, o.str("filename"),
        (o["genres"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }.orEmpty(), (o["rating"] as? JsonPrimitive)?.doubleOrNull,
        o.str("ep_title"), o.str("still"), o.str("ep_overview"), skip(o["intro"]), skip(o["credits"]))
    private fun skip(v: kotlinx.serialization.json.JsonElement?): Skip? {
        val a = (v as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.doubleOrNull } ?: return null
        return if (a.size == 2 && a[1] > a[0]) Skip(a[0], a[1]) else null
    }
    private val http = OkHttpClient.Builder().connectTimeout(2, TimeUnit.SECONDS).readTimeout(10, TimeUnit.SECONDS).build()

    /** Opens the server's dashboard in the browser, through a link that works once: [BASE]'s secret would stay in its history. */
    fun openDashboard() {
        val path = runCatching {
            http.newCall(Request.Builder().url("$BASE/admin/open-link").post(ByteArray(0).toRequestBody()).build()).execute().use { r ->
                if (r.isSuccessful) Json.parseToJsonElement(r.body!!.string()).jsonObject.str("path") else null
            }
        }.getOrNull() ?: "/"
        runCatching { java.awt.Desktop.getDesktop().browse(java.net.URI("http://localhost:7000$path")) }
    }

    /** Matching status from core, when the server exposes it. */
    fun matchingSummary(): String? = runCatching {
        http.newCall(Request.Builder().url("$BASE/api/matching").build()).execute().use { r ->
            if (!r.isSuccessful) return@use null
            val status = Json.parseToJsonElement(r.body!!.string()).jsonObject
            listOfNotNull(status.str("film_summary"), status.str("show_summary")).joinToString("\n").ifBlank { null }
        }
    }.getOrNull()

    /** Your titles, newest first: a film per file, a show per series with its episodes. Empty when no server answers. */
    fun titles(): List<Pair<Title, Long>> = titles(quiet = false).orEmpty()

    /** As [titles], but null when the server doesn't answer (the sidebar's status). */
    fun titles(quiet: Boolean): List<Pair<Title, Long>>? {
        val files = runCatching {
            http.newCall(Request.Builder().url("$BASE/media").build()).execute().use { r -> Json.parseToJsonElement(r.body!!.string()).jsonObject["files"]!!.jsonArray.map { parse(it.jsonObject) } }
        }.getOrElse { if (!quiet) System.err.println("ServerMedia: $it"); return null }
        fun url(f: File) = "$BASE/media/${f.id}/" + URLEncoder.encode(f.filename ?: "video.mkv", "UTF-8").replace("+", "%20")
        return files.groupBy { if (it.kind == "episode") "show:" + (it.tmdb?.toString() ?: it.guess_title.lowercase()) else "own:" + (it.tmdb?.toString() ?: it.id) }
            .map { (key, group) ->
                val f = group.first()
                val show = f.kind == "episode"
                val owned = group.sortedWith(compareBy({ it.season ?: 0 }, { it.episode ?: 0 })).map {
                    OwnedFile(if (show) "S${it.season ?: 1} E${it.episode ?: 0}" else (it.filename ?: "File"), it.season, it.episode, url(it), it.id, it.epTitle, it.still, it.epOverview, it.intro, it.credits)
                }
                Title("own-$key", f.title ?: f.guess_title, f.poster, f.backdrop, f.year, f.rating, f.overview, isShow = show, tmdbId = f.tmdb?.toInt(), files = owned, genres = f.genres) to group.maxOf { it.added }
            }.sortedByDescending { it.second }
    }
}
