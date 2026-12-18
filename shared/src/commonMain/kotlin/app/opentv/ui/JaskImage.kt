package app.opentv.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.layout.ContentScale

enum class JaskImageSize { AS_IS, POSTER, BACKDROP, HERO }

typealias JaskImageLoader = @Composable (
    String?, String?, Modifier, ContentScale, Alignment, Float, ColorFilter?, ((Boolean) -> Unit)?,
) -> Unit

/** The platform image context for prefetching (desktop: Coil's); null where the platform prefetches its own way. */
val LocalJaskImageContext = staticCompositionLocalOf<Any?> { null }

/** An artwork loader can be supplied by a fixture without opening a network connection. */
val LocalJaskImageLoader = staticCompositionLocalOf<JaskImageLoader> {
    { url, description, modifier, scale, alignment, alpha, filter, onResult ->
        platformJaskImage(url, description, modifier, scale, alignment, alpha, filter, onResult)
    }
}

@Composable
fun JaskImage(
    url: String?,
    contentDescription: String?,
    modifier: Modifier = Modifier,
    contentScale: ContentScale = ContentScale.Fit,
    alignment: Alignment = Alignment.Center,
    alpha: Float = 1f,
    colorFilter: ColorFilter? = null,
    size: JaskImageSize = JaskImageSize.AS_IS,
    onResult: ((Boolean) -> Unit)? = null,
) {
    val sizedUrl = sizedArtworkUrl(url, size, LocalLayoutClass.current)
    LocalJaskImageLoader.current(sizedUrl, contentDescription, modifier, contentScale, alignment, alpha, colorFilter, onResult)
}

private val tmdbSize = Regex("""^(https?://image\.tmdb\.org/t/p/)(?:w\d+|original)/""")

internal fun tmdbImageSize(url: String?, size: String): String? =
    url?.replaceFirst(tmdbSize, "\$1$size/")

/**
 * A tiny pre-blurred copy of [url]'s poster ([cells] pixels wide), for badge glass to draw its slice of, as the phone's
 * rememberArtBackdrop does: made once per poster and kept, so a badge costs one small image draw. Null until it's ready
 * (and on platforms that draw their own).
 */
@Composable
internal expect fun rememberPosterFrost(url: String?, cells: Int): androidx.compose.ui.graphics.ImageBitmap?

internal expect fun prefetchJaskImages(context: Any, urls: List<String>, size: JaskImageSize)

internal expect fun sizedArtworkUrl(url: String?, size: JaskImageSize, layout: LayoutClass): String?

@Composable
internal expect fun platformJaskImage(
    url: String?, description: String?, modifier: Modifier, scale: ContentScale,
    alignment: Alignment, alpha: Float, filter: ColorFilter?, onResult: ((Boolean) -> Unit)?,
)
