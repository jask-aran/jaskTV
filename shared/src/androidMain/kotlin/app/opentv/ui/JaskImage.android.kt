package app.opentv.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.layout.ContentScale
import coil.compose.AsyncImage

internal actual fun sizedArtworkUrl(url: String?, size: JaskImageSize, layout: LayoutClass): String? = when (size) {
    JaskImageSize.AS_IS -> url
    JaskImageSize.POSTER -> tmdbImageSize(url, "w342")
    JaskImageSize.BACKDROP -> tmdbImageSize(url, "w780")
    JaskImageSize.HERO -> if (layout.isWide) url else tmdbImageSize(url, "original")
}

@Composable
internal actual fun platformJaskImage(
    url: String?, description: String?, modifier: Modifier, scale: ContentScale, alignment: Alignment,
    alpha: Float, filter: ColorFilter?, onResult: ((Boolean) -> Unit)?,
) {
    AsyncImage(url, description, modifier, alignment = alignment, contentScale = scale, alpha = alpha, colorFilter = filter,
        onSuccess = { onResult?.invoke(true) }, onError = { onResult?.invoke(false) })
}

/** Android's grids prefetch their own way (see the browse screens); nothing here. */
internal actual fun prefetchJaskImages(context: Any, urls: List<String>, size: JaskImageSize) {}

@Composable
internal actual fun rememberPosterFrost(url: String?, cells: Int): androidx.compose.ui.graphics.ImageBitmap? = null
