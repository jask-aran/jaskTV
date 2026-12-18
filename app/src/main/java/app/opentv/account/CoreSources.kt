package app.opentv.account

import android.net.Uri
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.util.concurrent.TimeUnit

/**
 * Every copy of one TMDB title, from the jaskTV server (its /api/sources, the same list the desktop clients draw):
 * your files on the server, your playlists' copies, and Prowlarr's torrents through its TorrServer. Each says what it
 * is (version, picture, size, seeders, the server's probe of the file) and what can be done with it: stream it or
 * download it to this device (both through [directUrl], which the server redirects to the file), or have the server
 * save it into its library ([save]), after which it plays from there on every device.
 */
object CoreSources {
    @Serializable data class Position(val p: Long = 0, val d: Long = 0)
    @Serializable data class Probe(val duration: Double = 0.0, val video: String? = null, val audio: String? = null, val width: Int? = null,
        val height: Int? = null, val hdr: String? = null, val channels: Int? = null, val size: Double? = null) {
        /** "2160p · HEVC · HDR10 · DD+ · 5.1 · 14.2 GB · 1h 52m". */
        fun line(): String {
            val res = height?.let { h -> when (width ?: 0) { in 3800..Int.MAX_VALUE -> "2160p"; in 2500..3799 -> "1440p"; in 1900..2499 -> "1080p"; in 1260..1899 -> "720p"; else -> "${h}p" } }
            val codec = video?.let { when (it) { "hevc", "h265" -> "HEVC"; "h264" -> "H.264"; "av1" -> "AV1"; else -> it.uppercase() } }
            val sound = audio?.let { when (it) { "eac3" -> "DD+"; "ac3" -> "DD"; "aac" -> "AAC"; "truehd" -> "TrueHD"; "dts" -> "DTS"; "opus" -> "Opus"; else -> it.uppercase() } }
            val ch = channels?.let { when (it) { 8 -> "7.1"; 6 -> "5.1"; 2 -> "Stereo"; 1 -> "Mono"; else -> "$it ch" } }
            val mins = (duration / 60).toInt().takeIf { it > 0 }?.let { if (it >= 60) "${it / 60}h ${it % 60}m" else "${it}m" }
            return listOfNotNull(res, codec, hdr, sound, ch, size?.let(::sizeText), mins).joinToString(" · ")
        }
    }
    @Serializable data class Source(
        val key: String,
        /** "server", "playlist" or "torrent". */
        val origin: String = "playlist",
        /** "Your server", the playlist's name, or the torrent's indexer. */
        val from: String = "",
        /** What sets it apart: "Spanish · HDR · 4K", "1080p HDR". */
        val version: String = "",
        /** 4 = 4K, 3 = 1080p, 2 = 720p, 1 = SD, 0 = unknown. */
        val res: Int = 0,
        val size: Double? = null,
        val seeders: Long? = null,
        val file: String? = null,
        val container: String? = null,
        val pack: Boolean = false,
        val position: Position? = null,
        val probe: Probe? = null,
        val stream: Boolean = true,
        val device: Boolean = true,
        /** Can be saved into the server's library (not already there). */
        val server: Boolean = false,
    )
    @Serializable data class Saving(val id: String, val state: String = "queued", val label: String = "", val size: Double = 0.0,
        val got: Double = 0.0, val error: String? = null)
    @Serializable data class Listing(val sources: List<Source> = emptyList(), val torrents: String = "off", val saving: List<Saving> = emptyList())

    private val json = Json { ignoreUnknownKeys = true; coerceInputValues = true }
    // Torrents and sizes can take several seconds the first time.
    private val http = OkHttpClient.Builder().connectTimeout(4, TimeUnit.SECONDS).readTimeout(45, TimeUnit.SECONDS).build()

    /** The jaskTV server answering right now (at home, or through its public address), or null. Blocking. */
    fun core(): CoreDirectory.Endpoint? = CoreDirectory.endpoint("library")

    private fun get(path: String): String? {
        val c = core() ?: return null
        return runCatching {
            http.newCall(Request.Builder().url("${c.base}$path").header("Authorization", "Bearer ${c.secret}").build()).execute()
                .use { if (it.isSuccessful) it.body?.string() else null }
        }.getOrNull()
    }

    /** A film's ([season] null) or an episode's sources. [full] also searches torrents and reads the playlists' sizes. */
    suspend fun list(show: Boolean, tmdb: Long, season: Int?, episode: Int?, full: Boolean): Listing? = withContext(Dispatchers.IO) {
        val q = listOfNotNull(season?.let { "s=$it" }, episode?.let { "e=$it" }, "torrents=1".takeIf { full }).joinToString("&")
        get("/api/sources/${if (show) "show" else "movie"}/$tmdb" + (if (q.isEmpty()) "" else "?$q"))
            ?.let { runCatching { json.decodeFromString<Listing>(it) }.getOrNull() }
    }

    /** What the server's ffprobe says about [key]'s file (a second or two the first time, then kept). */
    suspend fun probe(key: String): Probe? = withContext(Dispatchers.IO) {
        get("/api/probe?k=${Uri.encode(key)}")?.let { runCatching { json.decodeFromString<Probe>(it) }.getOrNull() }
    }

    /** The address that plays or downloads [key] (the secret in the path, as players can't send headers). */
    fun directUrl(key: String): String? = core()?.let { "${it.base}/s/${it.secret}/api/direct?k=${Uri.encode(key)}" }

    /** Has the server fetch [source] into its library. Returns what to tell the user. */
    suspend fun save(source: Source, show: Boolean, tmdb: Long, season: Int?, episode: Int?, episodeTitle: String?): String = withContext(Dispatchers.IO) {
        val c = core() ?: return@withContext "Your jaskTV server isn't reachable"
        val body = buildJsonObject {
            put("key", source.key); put("tmdb", tmdb); put("show", show); put("version", source.version)
            season?.let { put("season", it) }; episode?.let { put("episode", it) }; episodeTitle?.let { put("episodeTitle", it) }
        }.toString()
        runCatching {
            http.newCall(Request.Builder().url("${c.base}/api/save").header("Authorization", "Bearer ${c.secret}")
                .post(body.toRequestBody("application/json".toMediaType())).build()).execute().use { r ->
                val answer = r.body?.string().orEmpty()
                if (r.isSuccessful) "Saving to ${c.name}. It plays from there on every device when it's done."
                else runCatching { json.decodeFromString<JsonObject>(answer)["error"]?.jsonPrimitive?.content }.getOrNull() ?: "${c.name} couldn't save that"
            }
        }.getOrElse { "Couldn't reach ${c.name}" }
    }

    fun sizeText(bytes: Double): String = if (bytes >= 1e9) "%.1f GB".format(bytes / 1e9) else "%.0f MB".format(bytes / 1e6)
}
