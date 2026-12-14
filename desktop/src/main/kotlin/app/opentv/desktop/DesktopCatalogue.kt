/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop


/** One title as the desktop UI draws it; mirrors the phone's HomeTitle. */
data class Title(
    val key: String, val title: String, val poster: String?, val backdrop: String?, val year: Int?,
    val rating: Double?, val overview: String?, val rank: Int? = null,
    val movieId: Long? = null, val seriesId: Long? = null,
    val network: String? = null, val networkLogo: String? = null, val status: String? = null, val quality: Int = 0,
    val isShow: Boolean = false,
    /** TMDB's id for it (films and shows), for the title page's details. */
    val tmdbId: Int? = null,
    /** Your own files on the jaskTV server (films: one; shows: every episode you have). */
    val files: List<OwnedFile> = emptyList(),
    val genres: List<String> = emptyList(),
)

data class Section(val title: String, val wide: Boolean, val items: List<Title>)
data class Home(val featured: List<Title>, val sections: List<Section>, val all: List<Title>)

/** The Movies and Shows homes and search, from the jaskTV server's /api (the same the Rune and web clients show). */
object DesktopCatalogue {
    suspend fun movies(): Home = Api.home(shows = false) ?: error("the jaskTV server didn't answer")

    suspend fun shows(): Home = Api.home(shows = true) ?: error("the jaskTV server didn't answer")

    /** A title TMDB mentions (cast, collection, "More like this"): its page reads what you can play of it. */
    suspend fun resolve(ref: app.opentv.catalogue.TitleRef): Title =
        Title((if (ref.movie) "movie:" else "show:") + ref.tmdbId, ref.title, ref.poster, null, ref.year, ref.rating, null, tmdbId = ref.tmdbId,
            isShow = !ref.movie)

    suspend fun search(query: String): List<Title> = Api.search(query)

    /** Provider names carry tags ("EN - The Office (2005) 4K"); keep the title. */
    fun cleanTitle(raw: String): String = raw
        .replace(Regex("""^\s*[A-Z]{2,3}\s*[-|:]\s*"""), "")
        .replace(Regex("""\s*\b(4K|UHD|FHD|HD|SD|HEVC|H\.?26[45]|MULTI|VOSTFR)\b"""), "")
        .replace(Regex("""\s+"""), " ").trim()
}
