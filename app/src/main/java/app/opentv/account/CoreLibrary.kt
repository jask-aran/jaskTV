package app.opentv.account

import app.opentv.data.model.Download
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.util.concurrent.TimeUnit

/**
 * The home library on jasktv-core: copies core has downloaded into its own storage and serves to devices on the home
 * network. Downloads go to this device or to core ([destination]); core's copies play straight from it.
 */
object CoreLibrary {
    enum class Destination { DEVICE, CORE }

    /** Where the Download sheet saves to. Back to this device whenever no core with a library is reachable. */
    val destination = MutableStateFlow(Destination.DEVICE)

    @Serializable data class Item(
        val id: String, val kind: String = "movie", val tmdb: Long? = null, val title: String = "", val year: Int? = null,
        val season: Int? = null, val episode: Int? = null, val episode_title: String? = null, val label: String = "",
        val poster: String? = null, val state: String = "queued", val error: String? = null, val size: Long = 0,
        val got: Long = 0, val added: Long = 0, val file: String = "",
    )
    @Serializable data class Listing(val items: List<Item> = emptyList(), val free: Long? = null)

    private val json = Json { ignoreUnknownKeys = true }
    private val http = OkHttpClient.Builder().connectTimeout(3, TimeUnit.SECONDS).readTimeout(10, TimeUnit.SECONDS).build()

    /** The core that keeps a library, when one is on this network. */
    fun core(): CoreDirectory.Endpoint? = CoreDirectory.endpoint("library")

    suspend fun list(): Listing? = withContext(Dispatchers.IO) {
        val c = core() ?: return@withContext null
        runCatching {
            http.newCall(Request.Builder().url("${c.base}/library").header("Authorization", "Bearer ${c.secret}").build()).execute()
                .use { if (it.isSuccessful) json.decodeFromString<Listing>(it.body!!.string()) else null }
        }.getOrNull()
    }

    /** Asks core to fetch [d] into its storage. Returns what to tell the user. */
    suspend fun add(d: Download, label: String? = null): String = withContext(Dispatchers.IO) {
        val c = core() ?: return@withContext "No jaskTV server with storage on this network"
        val body = buildJsonObject {
            put("kind", if (d.season != null) "episode" else "movie")
            put("title", d.seriesTitle ?: d.title)
            d.season?.let { put("season", it) }; d.episode?.let { put("episode", it) }
            if (d.seriesTitle != null) put("episode_title", d.title)
            put("label", label ?: d.tag.orEmpty())
            d.posterUrl?.let { put("poster", it) }
            put("url", d.sourceUrl)
        }.toString()
        runCatching {
            http.newCall(Request.Builder().url("${c.base}/library").header("Authorization", "Bearer ${c.secret}")
                .post(body.toRequestBody("application/json".toMediaType())).build()).execute().use { it.isSuccessful }
        }.fold({ ok -> if (ok) "Saving to ${c.name}: ${d.title}" else "${c.name} couldn't take that copy" },
            { "Couldn't reach ${c.name}" })
    }

    suspend fun remove(id: String): Boolean = withContext(Dispatchers.IO) {
        val c = core() ?: return@withContext false
        runCatching {
            http.newCall(Request.Builder().url("${c.base}/library/$id/remove").header("Authorization", "Bearer ${c.secret}")
                .post(ByteArray(0).toRequestBody()).build()).execute().use { it.isSuccessful }
        }.getOrDefault(false)
    }

    /** The address a player opens for a finished copy (the secret in the path, as players can't send headers). */
    fun playUrl(item: Item): String? = core()?.let { c ->
        "${c.base}/s/${c.secret}/library/${item.id}/${android.net.Uri.encode(item.file.ifBlank { "video" })}"
    }
}
