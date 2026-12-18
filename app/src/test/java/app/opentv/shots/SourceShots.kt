package app.opentv.shots

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import app.opentv.account.CoreSources.Listing
import app.opentv.account.CoreSources.Probe
import app.opentv.account.CoreSources.Saving
import app.opentv.account.CoreSources.Source
import app.opentv.data.model.Download
import app.opentv.ui.JaskSurfaceHost
import app.opentv.ui.vod.JaskTheme
import app.opentv.ui.vod.ServerSourcesPanel
import app.opentv.ui.vod.SourceMode
import app.opentv.ui.vod.SourcesSheet

/** The server-backed Sources list on a film, with the kinds of copy the server sends (from a real answer, trimmed). */
@Composable
internal fun ServerSourcesPrototype(mode: SourceMode = SourceMode.WATCH) {
    val p = { w: Int, h: Int, v: String, a: String, ch: Int, gb: Double, hdr: String? -> Probe(6540.0, v, a, w, h, hdr, ch, gb * 1e9) }
    val listing = Listing(torrents = "done", saving = listOf(Saving("1", "running", "French · HDR · 4K", 20.6e9, 8.1e9)), sources = listOf(
        Source("own:1", "server", "Your server", "1080p", 3, 4.1e9, file = "Bone.Temple.2026.1080p.BluRay.x265.mkv", container = "MKV",
            probe = p(1920, 1036, "hevc", "eac3", 6, 4.1, null), server = false),
        Source("movie|a|1", "playlist", "strong8k", "English", 3, 2.16e9, container = "MKV", probe = p(1920, 800, "h264", "aac", 6, 2.16, null), server = true),
        Source("movie|a|2", "playlist", "strong8k", "Hindi · English", 3, 3.6e9, container = "MKV", probe = p(1920, 800, "h264", "aac", 6, 3.6, null), server = true),
        Source("movie|a|3", "playlist", "strong8k", "Spanish · HDR · 4K", 4, 48.3e9, container = "MKV", probe = p(3840, 1600, "hevc", "eac3", 6, 48.3, "HDR10"), server = true),
        Source("movie|a|4", "playlist", "strong8k", "Arabic · 4K", 4, 8.8e9, container = "MKV", server = true),
        Source("tor:1", "torrent", "YTS", "4K", 4, 5.24e9, seeders = 100, file = "28 Years Later The Bone Temple (2026) 2160p WEBRip 5.1 10Bit x265 -YTS", server = true),
        Source("tor:2", "torrent", "YTS", "1080p", 3, 2.17e9, seeders = 100, file = "28 Years Later The Bone Temple (2026) 1080p WEBRip 5.1 x264 -YTS", server = true),
        Source("tor:3", "torrent", "YTS", "720p", 2, 1.05e9, seeders = 18, file = "28 Years Later The Bone Temple (2026) 720p BRRip x264 -YTS", server = true),
    ))
    JaskTheme {
        JaskSurfaceHost(Modifier.fillMaxSize().background(Color(0xFF101012)), background = {}) {
            SourcesSheet("28 Years Later: The Bone Temple", "2026", mode, null, {}, chooseDestination = false) {
                ServerSourcesPanel(show = false, tmdb = 1272837, season = null, episode = null, episodeTitle = null, mode = mode,
                    template = Download(mediaKey = "movie:1", kind = "MOVIE", title = "28 Years Later", posterUrl = null, tag = null, sourceUrl = "", systemId = 0, createdMillis = 0),
                    onPlay = {}, toPhone = { "" }, onNone = {}, preview = listing)
            }
        }
    }
}
