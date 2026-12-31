package app.jasktv.rune

import android.content.ComponentCallbacks2
import android.content.Context
import android.content.res.Configuration
import android.net.ConnectivityManager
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

// The film in memory, film.rs (android.rs has these): 0 is "not yet", below 0 the end or a failure.
private external fun providerOpen(url: String): Long
private external fun providerHead(id: Long): Long
private external fun providerRead(id: Long, at: Long, buffer: ByteBuffer, length: Int): Int
private external fun providerMark(position: Long, readTo: Long, duration: Long, mobile: Boolean)
private external fun providerTrim()

private const val END = -1
private const val UNSUPPORTED = -2L

/** The film Rust holds in memory for the address being played: exo.rs decides which addresses have one. */
internal class HeldFilm {
    @Volatile private var refused = ""

    /** Its number in android.rs, or 0 when this address is read some other way. */
    fun number(url: String): Long = if (url == refused) 0 else providerOpen(url)

    /** The server can't give parts of this one. */
    fun refuse(url: String) { refused = url }

    fun mark(position: Long, readTo: Long, duration: Long, mobile: Boolean) = providerMark(position, readTo, duration, mobile)
}

/** Reads the film from memory, where it is being loaded, and everything else from [other]. */
@OptIn(UnstableApi::class)
internal class ProviderSource(
    private val held: HeldFilm,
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
        id = if (dataSpec.httpMethod == DataSpec.HTTP_METHOD_GET) held.number(url) else 0
        elsewhere = id == 0L
        if (elsewhere) return other.open(dataSpec)
        transferInitializing(dataSpec)
        var size: Long
        while (true) {
            size = providerHead(id)
            if (size > 0) break
            if (size == UNSUPPORTED) {
                held.refuse(url)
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

/** One pane's player-memory caps in bytes for Wi-Fi and mobile data: alone, beside a Rust-held stream, and total. */
internal data class ExoMemoryLimits(
    val wifiAlone: Long, val wifiBeside: Long, val wifiTotal: Long,
    val mobileAlone: Long, val mobileBeside: Long, val mobileTotal: Long,
)

/**
 * What ExoPlayer holds itself. Of a film Rust has in memory, a few seconds: skipping reads it again from there. Of
 * anything else (live TV, a playlist of pieces, a server that can't give parts of a file), a minute and what was just seen.
 */
@OptIn(UnstableApi::class)
internal class PlayerMemory(context: Context) : ComponentCallbacks2 {
    val allocator = DefaultAllocator(true, C.DEFAULT_BUFFER_SEGMENT_SIZE)
    private val network = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
    private var asked = 0L
    private var metered = false

    private data class Limits(val alone: Int, val beside: Int, val slack: Int)

    // Rust sets these per pane slot; the defaults are the former single-player caps until the first open tells it.
    @Volatile private var wifiLimits = Limits(DEFAULT_ALONE, DEFAULT_BESIDE, SLACK)
    @Volatile private var mobileLimits = Limits(DEFAULT_ALONE, DEFAULT_BESIDE, SLACK)

    init { context.applicationContext.registerComponentCallbacks(this) }

    /** Sets this pane's caps in bytes for Wi-Fi and mobile data; Rust counts them inside the pane's share. */
    fun setLimits(wifiAlone: Long, wifiBeside: Long, wifiTotal: Long, mobileAlone: Long, mobileBeside: Long, mobileTotal: Long) {
        wifiLimits = limits(wifiAlone, wifiBeside, wifiTotal)
        mobileLimits = limits(mobileAlone, mobileBeside, mobileTotal)
    }

    private fun limits(alone: Long, beside: Long, total: Long): Limits {
        val a = alone.coerceIn(0L, Int.MAX_VALUE.toLong()).toInt()
        val b = beside.coerceIn(0L, a.toLong()).toInt()
        val slack = (total - alone).coerceIn(0L, SLACK.toLong()).toInt()
        return Limits(a, b, slack)
    }

    private fun current(): Limits = if (mobile()) mobileLimits else wifiLimits

    /** The byte cap now: `beside` when Rust holds a film or live store of this stream, otherwise `alone`. */
    fun limit(beside: Boolean): Int = current().let { if (beside) it.beside else it.alone }

    /** Whether this is mobile data, or a hotspot of it. */
    fun mobile(): Boolean {
        val now = SystemClock.elapsedRealtime()
        if (asked == 0L || now - asked > 3_000) { asked = now; metered = runCatching { network?.isActiveNetworkMetered }.getOrNull() == true }
        return metered
    }

    override fun onTrimMemory(level: Int) {
        @Suppress("DEPRECATION")
        if (level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW || level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL) providerTrim()
    }

    override fun onConfigurationChanged(config: Configuration) = Unit

    @Deprecated("Deprecated in Java")
    override fun onLowMemory() = providerTrim()

    fun loadControl(minMs: Int, maxMs: Int, startMs: Int, restartMs: Int, live: () -> Boolean, film: () -> Boolean): LoadControl =
        object : DefaultLoadControl(allocator, minMs, maxMs, startMs, restartMs, C.LENGTH_UNSET, false, LoadRate.KEEP_MILLIS.toInt(), true) {
            private var resting = false

            override fun calculateTargetBufferBytes(selections: Array<out ExoTrackSelection?>): Int = limit(film())

            override fun shouldStartPlayback(parameters: LoadControl.Parameters): Boolean =
                // A file comes faster than it plays, so a second is enough to start on; more once it has run dry.
                if (live()) super.shouldStartPlayback(parameters)
                else parameters.bufferedDurationUs >= if (parameters.rebuffering) 3_000_000 else 1_000_000

            override fun shouldContinueLoading(parameters: LoadControl.Parameters): Boolean {
                if (live()) return super.shouldContinueLoading(parameters)
                val lim = current()
                val held = allocator.totalBytesAllocated
                val ahead = parameters.bufferedDurationUs
                // Never starved by a heavy stretch, but never over the pane's share either.
                if (ahead < 2_000_000) {
                    val cap = if (film()) lim.beside else lim.alone + lim.slack
                    return held < cap
                }
                if (film()) return ahead < 12_000_000 && held < lim.beside
                // A minute ahead, topped up when half is gone.
                if (ahead < 30_000_000) resting = false else if (ahead >= 60_000_000) resting = true
                return !resting && held < lim.alone
            }
        }

    companion object {
        /** Beside a film in Rust's memory: backend.rs QUEUES. */
        const val DEFAULT_BESIDE = 48 * 1024 * 1024
        const val DEFAULT_ALONE = 96 * 1024 * 1024
        private const val SLACK = 16 * 1024 * 1024
    }
}
