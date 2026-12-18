package app.opentv.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asComposeImageBitmap
import androidx.compose.ui.layout.ContentScale
import coil3.PlatformContext
import coil3.SingletonImageLoader
import coil3.asImage
import coil3.compose.AsyncImage
import coil3.compose.LocalPlatformContext
import coil3.memory.MemoryCache
import coil3.request.ImageRequest
import coil3.size.Size
import coil3.toBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.jetbrains.skia.Bitmap
import org.jetbrains.skia.Canvas
import org.jetbrains.skia.FilterTileMode
import org.jetbrains.skia.Image
import org.jetbrains.skia.ImageFilter
import org.jetbrains.skia.Paint
import org.jetbrains.skia.Rect
import org.jetbrains.skia.SamplingMode

internal actual fun sizedArtworkUrl(url: String?, size: JaskImageSize, layout: LayoutClass): String? = when (size) {
    JaskImageSize.AS_IS -> url
    JaskImageSize.POSTER -> tmdbImageSize(url, "w342")
    JaskImageSize.BACKDROP -> tmdbImageSize(url, "w780")
    JaskImageSize.HERO -> tmdbImageSize(url, "original")
}

// Decode a sized TMDB image once at its supplied resolution. Prefetch and display use the same key,
// including for the first draw when a card scrolls back into view. Let Coil size originals to the view.
private fun artworkRequest(context: PlatformContext, url: String) = ImageRequest.Builder(context)
    .data(url)
    .memoryCacheKey(url)
    .placeholderMemoryCacheKey(url)
    .apply { if ("image.tmdb.org/t/p/w" in url) size(Size.ORIGINAL) }
    .build()

@Composable
internal actual fun platformJaskImage(
    url: String?, description: String?, modifier: Modifier, scale: ContentScale, alignment: Alignment,
    alpha: Float, filter: ColorFilter?, onResult: ((Boolean) -> Unit)?,
) {
    val context = LocalPlatformContext.current
    val model = remember(context, url) { url?.let { artworkRequest(context, it) } }
    AsyncImage(model, description, modifier, alignment = alignment, contentScale = scale, alpha = alpha, colorFilter = filter,
        filterQuality = FilterQuality.High, onSuccess = { onResult?.invoke(true) }, onError = { onResult?.invoke(false) })
}

internal actual fun prefetchJaskImages(context: Any, urls: List<String>, size: JaskImageSize) {
    val ctx = context as PlatformContext
    val loader = SingletonImageLoader.get(ctx)
    for (url in urls) {
        val sized = sizedArtworkUrl(url, size, LayoutClass.TABLET) ?: continue
        if (loader.memoryCache?.get(MemoryCache.Key(sized)) == null) loader.enqueue(artworkRequest(ctx, sized))
    }
}

@Composable
internal actual fun rememberPosterFrost(url: String?, cells: Int): ImageBitmap? {
    val sized = sizedArtworkUrl(url, JaskImageSize.POSTER, LayoutClass.TABLET) ?: return null
    val cache = SingletonImageLoader.get(LocalPlatformContext.current).memoryCache ?: return null
    val key = MemoryCache.Key("frost:$cells:$sized")
    var frost by remember(key) { mutableStateOf(cache[key]?.image?.toBitmap()?.asComposeImageBitmap()) }
    if (frost == null) LaunchedEffect(key) {
        val poster = cache[MemoryCache.Key(sized)]?.image ?: return@LaunchedEffect
        val small = withContext(Dispatchers.Default) { makeFrost(poster.toBitmap(), cells) }
        cache[key] = MemoryCache.Value(small.asImage())
        frost = small.asComposeImageBitmap()
    }
    return frost
}

// Approximately the same radius as the phone's two 3 x 3 box blurs.
private val frostFilter by lazy { ImageFilter.makeBlur(1.15f, 1.15f, FilterTileMode.CLAMP) }

/** Blur just the 24 px copy on a raster canvas. Both badges draw from that immutable bitmap. */
private fun makeFrost(source: Bitmap, width: Int): Bitmap {
    val height = (width * source.height / source.width.toFloat()).toInt().coerceAtLeast(1)
    val small = Bitmap().apply { allocN32Pixels(width, height) }
    Canvas(small).use { canvas ->
        Image.makeFromBitmap(source).use { image ->
            Paint().use { paint ->
                paint.imageFilter = frostFilter
                canvas.drawImageRect(image, Rect.makeWH(source.width.toFloat(), source.height.toFloat()),
                    Rect.makeWH(width.toFloat(), height.toFloat()), SamplingMode.MITCHELL, paint, true)
            }
        }
    }
    return small.setImmutable()
}
