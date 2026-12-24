package app.jasktv.rune

import android.app.ActivityManager
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.res.Configuration
import android.net.Uri
import android.os.SystemClock
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.PlaybackException
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSourceException
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.HttpDataSource
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.LoadControl
import androidx.media3.exoplayer.trackselection.ExoTrackSelection
import androidx.media3.exoplayer.upstream.DefaultAllocator
import java.io.IOException
import java.io.InterruptedIOException
import java.nio.ByteBuffer

// The provider connection in remote.rs (android.rs has these): 0 is "not yet", below 0 the end or a failure.
private external fun providerOpen(url: String): Long
private external fun providerHead(id: Long, at: Long): Long
private external fun providerRead(id: Long, at: Long, buffer: ByteBuffer, length: Int): Int
private external fun providerClose(id: Long)

private const val END = -1
private const val UNSUPPORTED = -2L

/** The one connection the film being played is read over, kept from one place in it to another. */
internal class ProviderConnection {
    private var id = 0L
    private var refused = ""

    /** The address read this way; "" for anything that isn't a film from a provider. Changing it lets go of the last. */
    var film = ""
        @Synchronized get
        @Synchronized set(value) {
            if (value == field) return
            close()
            field = value
        }

    @Synchronized fun reads(url: String) = film.isNotEmpty() && url == film && url != refused

    /** Its number in android.rs, or 0. */
    @Synchronized fun open(url: String): Long {
        if (!reads(url)) return 0
        if (id == 0L) id = providerOpen(url)
        if (id == 0L) refused = url
        return id
    }

    /** The server can't give parts of this one. */
    @Synchronized fun refuse(url: String) { refused = url; close() }

    @Synchronized fun close() { if (id != 0L) providerClose(id); id = 0 }
}

/** Reads the film over [connection], and everything else from [other]. Closing it keeps the connection for the next. */
@OptIn(UnstableApi::class)
internal class ProviderSource(
    private val connection: ProviderConnection,
    private val other: DataSource,
    private val onBytes: (Int) -> Unit,
) : BaseDataSource(true) {
    private var id = 0L
    private var spec: DataSpec? = null
    private var at = 0L
    private var left = 0L
    private var elsewhere = false
    private var started = false
    private val buffer = ByteBuffer.allocateDirect(64 * 1024)

    override fun open(dataSpec: DataSpec): Long {
        spec = dataSpec
        val url = dataSpec.uri.toString()
        id = if (dataSpec.httpMethod == DataSpec.HTTP_METHOD_GET) connection.open(url) else 0
        elsewhere = id == 0L
        if (elsewhere) return other.open(dataSpec)
        transferInitializing(dataSpec)
        var size: Long
        while (true) {
            size = providerHead(id, dataSpec.position)
            if (size > 0) break
            if (size == UNSUPPORTED) {
                connection.refuse(url)
                elsewhere = true
                return other.open(dataSpec)
            }
            if (size < 0) throw failure(size, dataSpec)
            stopIfAsked()
        }
        if (dataSpec.position > size) throw DataSourceException(PlaybackException.ERROR_CODE_IO_READ_POSITION_OUT_OF_RANGE)
        at = dataSpec.position
        left = if (dataSpec.length == C.LENGTH_UNSET.toLong()) size - at else minOf(dataSpec.length, size - at)
        started = true
        transferStarted(dataSpec)
        return left
    }

    override fun read(target: ByteArray, offset: Int, length: Int): Int {
        if (elsewhere) return other.read(target, offset, length)
        if (length == 0) return 0
        if (left == 0L) return C.RESULT_END_OF_INPUT
        val want = minOf(length.toLong(), left, buffer.capacity().toLong()).toInt()
        while (true) {
            val n = providerRead(id, at, buffer, want)
            if (n > 0) {
                buffer.clear()
                buffer.get(target, offset, n)
                at += n
                left -= n
                onBytes(n)
                bytesTransferred(n)
                return n
            }
            if (n == END) return C.RESULT_END_OF_INPUT
            if (n < 0) throw failure(n.toLong(), spec!!)
            stopIfAsked()
        }
    }

    // ExoPlayer interrupts the loading thread to skip or stop.
    private fun stopIfAsked() { if (Thread.currentThread().isInterrupted) throw InterruptedIOException() }

    private fun failure(code: Long, spec: DataSpec): IOException =
        if (code <= -100) HttpDataSource.InvalidResponseCodeException((-code).toInt(), null, null, emptyMap(), spec, ByteArray(0))
        else IOException("the provider's connection was lost")

    override fun getUri(): Uri? = if (elsewhere) other.uri else spec?.uri

    override fun getResponseHeaders(): Map<String, List<String>> = if (elsewhere) other.responseHeaders else emptyMap()

    override fun close() {
        if (elsewhere) other.close()
        // An open that was refused or skipped never started, and ExoPlayer's speed meter throws on an end without a start.
        if (started) transferEnded()
        started = false
        id = 0
        spec = null
        elsewhere = false
    }
}

/**
 * How much of a film stays in memory, by what this device has to spare: two thirds of it ahead, a third behind.
 * Measured as each film opens and every few seconds after, and held where it is when Android says memory is short.
 */
@OptIn(UnstableApi::class)
internal class FilmMemory(context: Context) : ComponentCallbacks2 {
    val allocator = DefaultAllocator(true, C.DEFAULT_BUFFER_SEGMENT_SIZE)
    private val activityManager = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager

    @Volatile var bytes = LEAST
        private set

    val behind: Long get() = bytes / 3L
    private var measured = 0L

    init { context.applicationContext.registerComponentCallbacks(this); measure() }

    fun measure() {
        measured = SystemClock.elapsedRealtime()
        val spare = ActivityManager.MemoryInfo().also { activityManager?.getMemoryInfo(it) }.let { it.availMem - it.threshold }
        // What the film holds already is ours to use again.
        bytes = share(Runtime.getRuntime().maxMemory(), spare, allocator.totalBytesAllocated.toLong())
    }

    override fun onTrimMemory(level: Int) {
        // Stops growing where it is. Cutting it would throw away what the film is about to need, to be fetched again.
        @Suppress("DEPRECATION")
        if (level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW || level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL) {
            measured = SystemClock.elapsedRealtime()
            bytes = minOf(bytes, maxOf(LEAST, allocator.totalBytesAllocated))
        }
    }

    override fun onConfigurationChanged(config: Configuration) = Unit

    @Deprecated("Deprecated in Java")
    override fun onLowMemory() { bytes = LEAST }

    /** Loads whenever there is room, as the desktop does, rather than in bursts with the connection idle between. */
    fun loadControl(minMs: Int, maxMs: Int, startMs: Int, restartMs: Int, live: () -> Boolean, near: () -> Boolean): LoadControl =
        object : DefaultLoadControl(allocator, minMs, maxMs, startMs, restartMs, C.LENGTH_UNSET, false, LoadRate.KEEP_MILLIS.toInt(), true) {
            private var resting = false

            override fun calculateTargetBufferBytes(selections: Array<out ExoTrackSelection?>): Int = bytes

            override fun shouldStartPlayback(parameters: LoadControl.Parameters): Boolean =
                // A file comes faster than it plays, so a second is enough to start on; more once it has run dry.
                if (live()) super.shouldStartPlayback(parameters)
                else parameters.bufferedDurationUs >= if (parameters.rebuffering) 3_000_000 else 1_000_000

            override fun shouldContinueLoading(parameters: LoadControl.Parameters): Boolean {
                if (live()) return super.shouldContinueLoading(parameters)
                if (SystemClock.elapsedRealtime() - measured > MEASURE_MILLIS) measure()
                val held = allocator.totalBytesAllocated
                val ahead = parameters.bufferedDurationUs
                if (near()) {
                    // Your own server is there whenever it is asked: a minute ahead, topped up when half is gone.
                    if (ahead < NEAR_US / 2) resting = false else if (ahead >= NEAR_US) resting = true
                    if (resting) return false
                }
                // Never starved by what is kept behind, whatever one heavy stretch weighs.
                return if (ahead < 2_000_000) held < bytes + SLACK else ahead < AHEAD_US && held < bytes
            }
        }

    companion object {
        const val LEAST = 64 * 1024 * 1024
        private const val MOST = 512L * 1024 * 1024
        private const val SLACK = 24 * 1024 * 1024
        private const val AHEAD_US = 300_000_000L
        private const val NEAR_US = 60_000_000L
        private const val MEASURE_MILLIS = 5_000L

        /** Two fifths of the memory nothing is using, but never more than the app itself is allowed with room to run. */
        fun share(allowed: Long, spare: Long, held: Long): Int =
            minOf(allowed * 65 / 100, held + spare.coerceAtLeast(0) * 2 / 5, MOST).coerceAtLeast(LEAST.toLong()).toInt()
    }
}
