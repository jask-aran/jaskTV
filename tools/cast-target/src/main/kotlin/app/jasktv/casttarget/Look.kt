package app.jasktv.casttarget

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Typeface
import android.text.TextUtils
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.animation.LinearInterpolator
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView

private const val INK = 0xFFF4F1ED.toInt()
private const val DIM = 0xFFA6A29E.toInt()

private fun Context.dp(v: Number) = (v.toFloat() * resources.displayMetrics.density).toInt()
private val medium: Typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)

private fun Context.text(size: Float, color: Int, face: Typeface = Typeface.DEFAULT) = TextView(this).apply {
    textSize = size; setTextColor(color); typeface = face; includeFontPadding = false
}

private fun lp(w: Int, h: Int, gravity: Int = Gravity.NO_GRAVITY) = FrameLayout.LayoutParams(w, h, gravity)
private const val FULL = FrameLayout.LayoutParams.MATCH_PARENT
private const val WRAP = FrameLayout.LayoutParams.WRAP_CONTENT

/** What is on the screen when no film is: the TV's name while it waits, a film's while that opens, and why one ended early. */
@SuppressLint("ViewConstructor")
class Waiting(context: Context, private val name: String) : FrameLayout(context) {
    private val mark = ImageView(context).apply { setImageResource(R.drawable.mark) }
    private val head = context.text(40f, INK, medium).apply { maxLines = 2; ellipsize = TextUtils.TruncateAt.END; setLineSpacing(0f, 1.1f) }
    private val body = context.text(18f, DIM).apply { maxWidth = context.dp(560); setLineSpacing(0f, 1.3f) }
    private val line = Opening(context)

    init {
        setBackgroundColor(Color.BLACK)
        val side = context.dp(56)
        addView(ImageView(context).apply { setImageResource(R.drawable.wordmark) }, lp(context.dp(117), context.dp(20)).apply { setMargins(side, context.dp(44), 0, 0) })
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            addView(mark, LinearLayout.LayoutParams(context.dp(80), context.dp(61)).apply { bottomMargin = context.dp(28) })
            addView(head)
            addView(body, LinearLayout.LayoutParams(WRAP, WRAP).apply { topMargin = context.dp(14) })
            addView(line, LinearLayout.LayoutParams(context.dp(220), context.dp(4)).apply { topMargin = context.dp(26) })
        }, lp(FULL, WRAP, Gravity.CENTER_VERTICAL).apply { marginStart = side; marginEnd = side })
    }

    fun ready(trouble: String?) {
        head.text = name
        body.text = trouble ?: "Ready. In jaskTV on another device, choose Play on and pick this TV."
        mark.visibility = VISIBLE; line.run(false); visibility = VISIBLE
    }

    fun opening(title: String?) {
        head.text = title ?: "Opening…"
        body.text = if (title != null) "Opening on $name" else name
        mark.visibility = GONE; line.run(true); visibility = VISIBLE
    }
}

/** A thin line with a light that passes along it, while a film opens. */
private class Opening(context: Context) : View(context) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private var moving: ValueAnimator? = null
    private var at = 0f

    fun run(on: Boolean) {
        moving?.cancel(); visibility = if (on) VISIBLE else INVISIBLE
        moving = if (on) ValueAnimator.ofFloat(-0.35f, 1f).apply { duration = 1100; repeatCount = ValueAnimator.INFINITE; interpolator = LinearInterpolator(); addUpdateListener { at = it.animatedValue as Float; invalidate() }; start() } else null
    }

    override fun onDraw(c: Canvas) {
        val (w, h) = width.toFloat() to height.toFloat()
        paint.color = 0x33FFFFFF; c.drawRoundRect(0f, 0f, w, h, h / 2, h / 2, paint)
        paint.color = INK; val a = (at * w).coerceAtLeast(0f); val b = ((at + 0.35f) * w).coerceAtMost(w)
        if (b > a) c.drawRoundRect(a, 0f, b, h, h / 2, h / 2, paint)
    }
}

/** Over the film: what it is, how far it is, and whether it plays. Comes with any press and goes by itself. */
@SuppressLint("ViewConstructor")
class Controls(context: Context, private val toggle: () -> Unit, private val seek: (Long) -> Unit) : FrameLayout(context) {
    private val title = context.text(26f, INK, medium).apply { maxLines = 1; ellipsize = TextUtils.TruncateAt.END }
    private val badge = context.text(13f, INK, medium).apply { setBackgroundResource(R.drawable.badge); val x = context.dp(9); val y = context.dp(6); setPadding(x, y, x, y); visibility = GONE }
    private val state = ImageView(context).apply { setOnClickListener { toggle() } }
    private val now = context.text(16f, INK, medium)
    private val left = context.text(16f, DIM)
    private val bar = Bar(context) { seek(it) }
    private val hide = Runnable { show(false) }
    /** Paused, or on the way somewhere: then they stay. */
    private var stay = false
    val shown get() = alpha > 0f && visibility == VISIBLE

    init {
        visibility = INVISIBLE; alpha = 0f
        val side = context.dp(56)
        addView(View(context).apply { setBackgroundResource(R.drawable.shade) }, lp(FULL, context.dp(250), Gravity.BOTTOM))
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            addView(LinearLayout(context).apply {
                gravity = Gravity.CENTER_VERTICAL
                addView(title, LinearLayout.LayoutParams(0, WRAP, 1f)); addView(badge, LinearLayout.LayoutParams(WRAP, WRAP).apply { marginStart = context.dp(16) })
            })
            addView(LinearLayout(context).apply {
                gravity = Gravity.CENTER_VERTICAL
                addView(state, LinearLayout.LayoutParams(context.dp(32), context.dp(32)))
                addView(now, LinearLayout.LayoutParams(WRAP, WRAP).apply { marginStart = context.dp(16) })
                addView(bar, LinearLayout.LayoutParams(0, context.dp(32), 1f).apply { marginStart = context.dp(16); marginEnd = context.dp(16) })
                addView(this@Controls.left)
            }, LinearLayout.LayoutParams(FULL, WRAP).apply { topMargin = context.dp(18) })
        }, lp(FULL, WRAP, Gravity.BOTTOM).apply { setMargins(side, 0, side, context.dp(44)) })
    }

    fun show(on: Boolean) {
        removeCallbacks(hide)
        if (on) { visibility = VISIBLE; animate().alpha(1f).setDuration(140).withEndAction(null); if (!stay) postDelayed(hide, 4000) }
        else animate().alpha(0f).setDuration(260).withEndAction { visibility = INVISIBLE }
    }

    fun film(name: String) { title.text = name; badge.visibility = GONE }

    fun picture(width: Int, height: Int, hdr: Boolean) {
        val size = when { width > 2600 || height > 1500 -> "4K"; width > 1900 || height > 1000 -> "1080p"; width > 1200 || height > 700 -> "720p"; else -> null }
        badge.text = listOfNotNull(size, if (hdr) "HDR" else null).joinToString(" ")
        badge.visibility = if (badge.text.isEmpty()) GONE else VISIBLE
    }

    /** Where it is, in ms; [to] is where the remote is taking it. */
    fun at(position: Long, ahead: Long, length: Long, plays: Boolean, to: Long?) {
        val stays = !plays || to != null
        if (stays != stay) { stay = stays; if (shown || !plays) show(true) }
        state.setImageResource(if (plays) R.drawable.pause else R.drawable.play)
        state.contentDescription = if (plays) "Pause" else "Play"
        val p = to ?: position
        now.text = clock(p); left.text = if (length > 0) "−" + clock(length - p) else ""
        bar.set(p, ahead, length)
    }

    private fun clock(ms: Long): String { val s = (ms / 1000).coerceAtLeast(0); return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60) }
}

@SuppressLint("ViewConstructor")
private class Bar(context: Context, private val go: (Long) -> Unit) : View(context) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private var p = 0f; private var a = 0f; private var length = 0L

    fun set(at: Long, ahead: Long, length: Long) {
        this.length = length
        p = if (length > 0) (at.toFloat() / length).coerceIn(0f, 1f) else 0f
        a = if (length > 0) (ahead.toFloat() / length).coerceIn(p, 1f) else 0f
        invalidate()
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent): Boolean {
        if (e.action == MotionEvent.ACTION_UP && length > 0) go((e.x / width).coerceIn(0f, 1f).times(length).toLong())
        return true
    }

    override fun onDraw(c: Canvas) {
        val h = context.dp(5).toFloat(); val r = context.dp(8).toFloat(); val (x0, x1) = r to width - r; val y = height / 2f; val w = x1 - x0
        fun part(to: Float, color: Int) { paint.color = color; c.drawRoundRect(x0, y - h / 2, x0 + w * to, y + h / 2, h / 2, h / 2, paint) }
        part(1f, 0x40FFFFFF); part(a, 0x66FFFFFF); part(p, INK); c.drawCircle(x0 + w * p, y, r, paint)
    }
}
