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

internal expect fun sizedArtworkUrl(url: String?, size: JaskImageSize, layout: LayoutClass): String?

@Composable
internal expect fun platformJaskImage(
    url: String?, description: String?, modifier: Modifier, scale: ContentScale,
    alignment: Alignment, alpha: Float, filter: ColorFilter?, onResult: ((Boolean) -> Unit)?,
)
