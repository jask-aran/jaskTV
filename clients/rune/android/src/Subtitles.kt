package app.jasktv.rune

import android.content.Context
import android.graphics.Typeface
import android.os.Looper
import android.text.Spanned
import android.text.style.CharacterStyle
import android.text.style.ForegroundColorSpan
import android.text.style.StyleSpan
import android.text.style.UnderlineSpan
import androidx.annotation.OptIn
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.text.Cue
import androidx.media3.common.util.Consumer
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ForwardingRenderer
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.text.TextOutput
import androidx.media3.exoplayer.text.TextRenderer
import androidx.media3.extractor.text.CuesWithTiming
import androidx.media3.extractor.text.DefaultSubtitleParserFactory
import androidx.media3.extractor.text.SubtitleParser

// Text subtitles are drawn by Rune, the same as on Windows (subs.rs): this hands them over as they come up, as the ASS
// events FFmpeg makes of them there. Pictures stay with Media3's SubtitleView, which only moves and scales them.

/** The styles of an ASS track, under the number its lines come with (exo.rs `subtitle_script`). */
private external fun subtitleScript(id: Int, head: String)

/** The text that is up now, "script<tab>event" a line, or nothing (exo.rs `subtitles_shown`). */
private external fun subtitlesShown(gen: Int, atMs: Int, lines: String)

/** What the player was told of subtitles (subs.rs `How`). The playback thread reads [laterUs]. */
internal class SubtitleSettings {
    @Volatile var laterUs = 0L
    var scale = 1f
    var lift = 0f
    var clear = 0f

    fun reset() {
        laterUs = 0L
        scale = 1f
        lift = 0f
        clear = 0f
    }
}

/** Media3's own renderers, but that subtitles come up as much later as they're told to. */
@OptIn(UnstableApi::class)
internal class SubtitleRenderers(context: Context, private val how: SubtitleSettings) : DefaultRenderersFactory(context) {
    override fun buildTextRenderers(context: Context, output: TextOutput, outputLooper: Looper, extensionRendererMode: Int, out: ArrayList<Renderer>) {
        out.add(Later(TextRenderer(output, outputLooper), how))
    }

    private class Later(inner: Renderer, private val how: SubtitleSettings) : ForwardingRenderer(inner) {
        override fun render(positionUs: Long, elapsedRealtimeUs: Long) = super.render(positionUs - how.laterUs, elapsedRealtimeUs)

        // The film ends when all of its renderers have, and this one's clock may never get to the end.
        override fun isEnded(): Boolean = super.isEnded() || hasReadStreamToEnd()
    }
}

/** Media3's own parsers, but that ASS is handed on as it is in the file: Media3 makes less of it than subs.rs does. */
@OptIn(UnstableApi::class)
internal class SubtitleParsers : SubtitleParser.Factory {
    private val usual = DefaultSubtitleParserFactory()

    override fun supportsFormat(format: Format): Boolean = usual.supportsFormat(format)

    override fun getCueReplacementBehavior(format: Format): Int = usual.getCueReplacementBehavior(format)

    override fun create(format: Format): SubtitleParser =
        if (format.sampleMimeType == MimeTypes.TEXT_SSA && format.initializationData.size > 1) AssLines(format.initializationData[1]) else usual.create(format)

    private class AssLines(head: ByteArray) : SubtitleParser {
        // The same track has the same number every time it is opened. 0 is text without styles.
        private val id = head.contentHashCode().let { if (it == 0) 1 else it }

        init {
            subtitleScript(id, String(head, Charsets.UTF_8))
        }

        // A sample is "Dialogue: 0:00:00:00,0:00:02:50,ReadOrder,Layer,…": from its own time, for as long as the second says.
        override fun parse(data: ByteArray, offset: Int, length: Int, outputOptions: SubtitleParser.OutputOptions, output: Consumer<CuesWithTiming>) {
            val fields = String(data, offset, length, Charsets.UTF_8).substringAfter(':').trim().split(',', limit = 3)
            if (fields.size < 3) return
            val lasts = timeUs(fields[1]) ?: return
            val event = fields[2].replace("\r", "").replace("\n", "\\N")
            output.accept(CuesWithTiming(listOf(Cue.Builder().setText("$ASS$id\t$event").build()), 0L, lasts))
        }

        override fun getCueReplacementBehavior(): Int = Format.CUE_REPLACEMENT_BEHAVIOR_MERGE

        private fun timeUs(text: String): Long? {
            val n = text.trim().split(':', '.').map { it.toLongOrNull() ?: return null }
            return if (n.size == 4) ((n[0] * 60 + n[1]) * 60 + n[2]) * 1_000_000 + n[3] * 10_000 else null
        }
    }
}

/** Begins the text of a cue that is an ASS event. */
private const val ASS = "\u0001"

@OptIn(UnstableApi::class)
internal object Subtitles {
    /** Hands the text among [cues] to Rune, and returns the pictures. */
    fun show(gen: Int, cues: List<Cue>, atUs: Long): List<Cue> {
        val (pictures, texts) = cues.partition { it.bitmap != null }
        subtitlesShown(gen, (atUs / 1000).toInt(), texts.mapNotNull { event(it) }.joinToString("\n"))
        return pictures
    }

    private fun event(cue: Cue): String? {
        val text = cue.text ?: return null
        if (text.startsWith(ASS)) return text.substring(ASS.length)
        return "0\t0,0,Default,,0,0,0,,{\\an${place(cue)}}${marked(text)}"
    }

    /** Where a cue is, as on a number pad: at the top, in the middle or, as nearly all are, at the bottom. */
    private fun place(cue: Cue): Int = when {
        cue.line == Cue.DIMEN_UNSET -> 2
        cue.lineType == Cue.LINE_TYPE_NUMBER -> if (cue.line >= 0f && cue.line < 5f) 8 else 2
        cue.lineAnchor == Cue.ANCHOR_TYPE_MIDDLE && cue.line > 0.34f && cue.line < 0.66f -> 5
        cue.line < 0.34f && cue.lineAnchor != Cue.ANCHOR_TYPE_END -> 8
        else -> 2
    }

    /** The words with their italics, weight, underlines and colours as ASS says them. */
    private fun marked(text: CharSequence): String = buildString {
        var at = 0
        while (at < text.length) {
            val to = if (text is Spanned) text.nextSpanTransition(at, text.length, CharacterStyle::class.java) else text.length
            if (text is Spanned) {
                append("{\\r")
                for (span in text.getSpans(at, to, CharacterStyle::class.java)) {
                    when (span) {
                        is StyleSpan -> {
                            if (span.style and Typeface.ITALIC != 0) append("\\i1")
                            if (span.style and Typeface.BOLD != 0) append("\\b1")
                        }
                        is UnderlineSpan -> append("\\u1")
                        is ForegroundColorSpan -> {
                            val c = span.foregroundColor
                            append(String.format(java.util.Locale.ROOT, "\\c&H%02X%02X%02X&", c and 255, c shr 8 and 255, c shr 16 and 255))
                        }
                    }
                }
                append('}')
            }
            for (i in at until to) {
                when (val c = text[i]) {
                    '{' -> append("\\{{}")
                    '\\' -> append("\\\u2060")
                    '\n' -> append("\\N")
                    '\r' -> {}
                    else -> append(c)
                }
            }
            at = to
        }
    }

    /**
     * A picture as much larger and higher as it's to be: subs.rs `fitted`, which has the tests. [clear]: how much of the
     * foot of the picture the controls have.
     */
    fun fitted(cue: Cue, how: SubtitleSettings, clear: Float): Cue {
        val w = cue.size
        val h = cue.bitmapHeight
        val placed = w != Cue.DIMEN_UNSET && h != Cue.DIMEN_UNSET && cue.position != Cue.DIMEN_UNSET && cue.line != Cue.DIMEN_UNSET && cue.lineType == Cue.LINE_TYPE_FRACTION
        if (!placed || w <= 0f || h <= 0f) return cue
        val x = cue.position - w * before(cue.positionAnchor)
        val y = cue.line - h * before(cue.lineAnchor)
        val by = minOf(maxOf(how.scale, 0.1f), 1f / w, 1f / h)
        val nw = w * by
        val nh = h * by
        val low = y + h / 2 > 0.5f
        val foot = if (low) minOf(y + h - how.lift, 1f - clear) else y + nh
        return cue.buildUpon()
            .setPosition((x + w / 2 - nw / 2).coerceIn(0f, maxOf(0f, 1f - nw))).setPositionAnchor(Cue.ANCHOR_TYPE_START)
            .setLine((foot - nh).coerceIn(0f, maxOf(0f, 1f - nh)), Cue.LINE_TYPE_FRACTION).setLineAnchor(Cue.ANCHOR_TYPE_START)
            .setSize(nw).setBitmapHeight(nh).build()
    }

    private fun before(anchor: Int): Float = when (anchor) {
        Cue.ANCHOR_TYPE_MIDDLE -> 0.5f
        Cue.ANCHOR_TYPE_END -> 1f
        else -> 0f
    }

    /** Whether a track is pictures; Media3 keeps what it was in `codecs` once it has made cues of it. */
    fun isPicture(format: Format): Boolean = listOf(format.sampleMimeType, format.codecs).any {
        it == MimeTypes.APPLICATION_PGS || it == MimeTypes.APPLICATION_DVBSUBS || it == MimeTypes.APPLICATION_VOBSUB
    }
}
