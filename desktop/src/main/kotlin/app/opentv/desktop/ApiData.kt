/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.net.URLEncoder
import java.util.concurrent.TimeUnit

/** A saved place in a file, in ms. */
data class Position(val p: Long, val d: Long, val t: Long = 0) {
    val finished get() = d > 0 && p.toDouble() / d > .95
    val meaningful get() = finished || p >= if (d > 0) (d / 10).coerceIn(30_000L, 120_000L) else 120_000L
    val progress get() = if (d > 0) (p.toFloat() / d).coerceIn(0f, 1f) else 0f
}

/** One playable file of a title (a film's copy, an episode), as the server's /api/title lists it. */
data class Episode(val season: Int, val episode: Int, val label: String, val name: String?, val overview: String?, val still: String?,
    val url: String, val mediaKey: String, val position: Position?, val intro: Skip?, val credits: Skip?)

/** /api/title: what can be played of a title, with where you are in each. */
data class TitlePage(val own: List<Episode>, val copies: List<Episode>, val episodes: List<Episode>, val continuation: Watching? = null)

/**
 * The jaskTV server's client API (/api): the same homes, Keep watching, library, search and title pages the Rune and
 * web clients show, from the account the server is signed in to.
 */
object Api {
    private val http = OkHttpClient.Builder().connectTimeout(2, TimeUnit.SECONDS).readTimeout(40, TimeUnit.SECONDS).build()

    private fun get(path: String): JsonElement? = runCatching {
        http.newCall(Request.Builder().url(ServerMedia.BASE + path).build()).execute().use { r ->
            if (!r.isSuccessful) null else Json.parseToJsonElement(r.body!!.string())
        }
    }.getOrElse { System.err.println("api $path: $it"); null }

    fun post(path: String, body: JsonObject) {
        runCatching {
            http.newCall(Request.Builder().url(ServerMedia.BASE + path).post(body.toString().toRequestBody("text/plain".toMediaType())).build()).execute().close()
        }.onFailure { System.err.println("api $path: $it") }
    }

    private fun JsonObject.str(k: String) = (this[k] as? JsonPrimitive)?.takeIf { it.isString }?.content
    private fun JsonObject.long(k: String) = (this[k] as? JsonPrimitive)?.longOrNull
    private fun JsonObject.dbl(k: String) = (this[k] as? JsonPrimitive)?.doubleOrNull
    private fun JsonObject.bool(k: String) = (this[k] as? JsonPrimitive)?.booleanOrNull ?: false
    private fun JsonElement?.objects() = (this as? JsonArray)?.mapNotNull { it as? JsonObject }.orEmpty()
    private fun skip(v: JsonElement?): Skip? {
        val a = (v as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.doubleOrNull } ?: return null
        return if (a.size == 2 && a[1] > a[0]) Skip(a[0], a[1]) else null
    }
    private fun abs(url: String) = if (url.startsWith("/")) ServerMedia.BASE + url else url

    fun card(o: JsonObject) = Title(
        key = o.str("key") ?: "", title = o.str("title") ?: "", poster = o.str("poster"), backdrop = o.str("backdrop"), year = o.long("year")?.toInt(),
        rating = o.dbl("rating"), overview = o.str("overview"), rank = o.long("rank")?.toInt(), network = o.str("network"),
        networkLogo = o.str("networkLogo"), status = o.str("status"), quality = o.long("quality")?.toInt() ?: 0, isShow = o.bool("show"),
        tmdbId = o.long("tmdb")?.toInt(), genres = (o["genres"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }.orEmpty(),
    )

    private fun position(v: JsonElement?) = (v as? JsonObject)?.let { Position(it.long("p") ?: 0, it.long("d") ?: 0, it.long("t") ?: 0) }

    private fun episode(o: JsonObject) = Episode(o.long("season")?.toInt() ?: 0, o.long("episode")?.toInt() ?: 0, o.str("label") ?: "",
        o.str("name"), o.str("overview"), o.str("still"), abs(o.str("url") ?: ""), o.str("mediaKey") ?: "", position(o["position"]),
        skip(o["intro"]), skip(o["credits"]))

    private fun playing(o: JsonObject?): Playing? = o?.let {
        Playing(abs(it.str("url") ?: return null), it.str("title") ?: "", it.str("mediaKey"), it.str("subtitle"),
            it["next"].objects().mapNotNull(::playing), skip(it["intro"]), skip(it["credits"]), start = it.long("start"))
    }

    suspend fun home(shows: Boolean): Home? = withContext(Dispatchers.IO) {
        val o = get("/api/home/" + if (shows) "shows" else "movies") as? JsonObject ?: return@withContext null
        Home(o["featured"].objects().map(::card),
            o["shelves"].objects().map { s -> Section(s.str("title") ?: "", s.str("style") == "wide", s["items"].objects().map(::card)) },
            o["all"].objects().map(::card))
    }

    suspend fun search(q: String): List<Title> = withContext(Dispatchers.IO) {
        get("/api/search?q=" + URLEncoder.encode(q, "UTF-8")).objects().map(::card)
    }

    private fun watchingRow(w: JsonObject) = Watching(w.str("key") ?: "", card(w["card"] as? JsonObject ?: JsonObject(emptyMap())),
        w.str("name") ?: "", w.str("detail"), w.str("art"), w.dbl("progress")?.toFloat() ?: 0f, w.str("left"),
        playing(w["play"] as? JsonObject), w.bool("up_next"))

    suspend fun watching(): List<Watching> = withContext(Dispatchers.IO) {
        get("/api/watching").objects().map(::watchingRow)
    }

    suspend fun watchlist(): List<Title>? = withContext(Dispatchers.IO) {
        (get("/api/library") as? JsonObject)?.get("watchlist")?.objects()?.map(::card)
    }

    suspend fun setWatchlist(t: Title, saved: Boolean): List<Title>? = withContext(Dispatchers.IO) {
        val id = t.tmdbId ?: return@withContext null
        val body = buildJsonObject { put("tmdb", id); put("show", t.isShow); put("saved", saved) }
        runCatching {
            http.newCall(Request.Builder().url(ServerMedia.BASE + "/api/watchlist")
                .post(body.toString().toRequestBody("text/plain".toMediaType())).build()).execute().use { r ->
                if (!r.isSuccessful) null else (Json.parseToJsonElement(r.body!!.string()) as? JsonObject)
                    ?.get("watchlist")?.objects()?.map(::card)
            }
        }.getOrNull()
    }

    suspend fun page(t: Title): TitlePage? = withContext(Dispatchers.IO) {
        val id = t.tmdbId ?: return@withContext null
        val o = get("/api/title/${if (t.isShow) "show" else "movie"}/$id") as? JsonObject ?: return@withContext null
        TitlePage(o["own"].objects().map(::episode),
            o["copies"].objects().map { c -> Episode(0, 0, c.str("label") ?: "", null, null, null, abs(c.str("url") ?: ""), c.str("mediaKey") ?: "",
                position(c["position"]), null, null) },
            o["episodes"].objects().map(::episode), (o["continuation"] as? JsonObject)?.let(::watchingRow))
    }

    /** Saves where you are, to the account (provider titles) or the server (your own files). */
    fun savePosition(key: String, positionMs: Long, durationMs: Long) =
        post("/api/position", buildJsonObject { put("key", key); put("p", positionMs); put("d", durationMs) })
}
