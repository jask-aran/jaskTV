package app.opentv.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.layout.ContentScale
import coil3.compose.AsyncImage

internal actual fun sizedArtworkUrl(url: String?, size: JaskImageSize, layout: LayoutClass): String? = when (size) {
    JaskImageSize.AS_IS -> url
    JaskImageSize.POSTER -> tmdbImageSize(url, "w780")
    JaskImageSize.BACKDROP, JaskImageSize.HERO -> tmdbImageSize(url, "original")
}

@Composable
internal actual fun platformJaskImage(
    url: String?, description: String?, modifier: Modifier, scale: ContentScale, alignment: Alignment,
    alpha: Float, filter: ColorFilter?, onResult: ((Boolean) -> Unit)?,
) {
    AsyncImage(url, description, modifier, alignment = alignment, contentScale = scale, alpha = alpha, colorFilter = filter,
        onSuccess = { onResult?.invoke(true) }, onError = { onResult?.invoke(false) })
}
