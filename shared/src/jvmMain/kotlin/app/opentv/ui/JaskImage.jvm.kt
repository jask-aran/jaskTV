package app.opentv.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.layout.ContentScale
import coil3.compose.AsyncImage

internal actual fun sizedArtworkUrl(url: String?, size: JaskImageSize, layout: LayoutClass): String? = when (size) {
    JaskImageSize.AS_IS -> url
    // Cards are at most ~330px wide even scaled up: TMDB's w500 posters and w780 stills are sharp at that, and much
    // quicker to fetch than originals. The hero is drawn across the window, so it keeps the original.
    JaskImageSize.POSTER -> tmdbImageSize(url, "w500")
    JaskImageSize.BACKDROP -> tmdbImageSize(url, "w780")
    JaskImageSize.HERO -> tmdbImageSize(url, "original")
}

@Composable
internal actual fun platformJaskImage(
    url: String?, description: String?, modifier: Modifier, scale: ContentScale, alignment: Alignment,
    alpha: Float, filter: ColorFilter?, onResult: ((Boolean) -> Unit)?,
) {
    // Sized TMDB renditions decode whole and are scaled when drawn, with mipmaps (FilterQuality.High): Coil's own
    // downscale on desktop samples nearest-neighbour, which made posters look low-res and jagged.
    val whole = url != null && sizedRendition.containsMatchIn(url)
    val context = coil3.compose.LocalPlatformContext.current
    val model = androidx.compose.runtime.remember(url, whole) {
        if (whole) coil3.request.ImageRequest.Builder(context).data(url).size(coil3.size.Size.ORIGINAL).build() else url
    }
    AsyncImage(model, description, modifier, alignment = alignment, contentScale = scale, alpha = alpha, colorFilter = filter,
        filterQuality = androidx.compose.ui.graphics.FilterQuality.High,
        onSuccess = { onResult?.invoke(true) }, onError = { onResult?.invoke(false) })
}

private val sizedRendition = Regex("""image\.tmdb\.org/t/p/w\d+/""")
