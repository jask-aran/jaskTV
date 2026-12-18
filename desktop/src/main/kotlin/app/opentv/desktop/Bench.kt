/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.io.File

/**
 * `JASKTV_BENCH=<file>`: once the Movies home has loaded, sits still for 3 s, scrolls it 6000 dp down over 3 s and back
 * over 3 s, writes the frame intervals (idle and scrolling) and the heap to the file, and quits. It writes `<file>.started`
 * as it begins, so a script outside can sample the process's CPU over the same seconds (tools in jaskTV-build).
 * The same run the Rune client's window script does, for comparing the two.
 */
object Bench {
    private val out = System.getenv("JASKTV_BENCH")

    @Composable
    fun scroll(grid: LazyGridState) {
        if (out == null) return
        val px = with(LocalDensity.current) { 6000.dp.toPx() }
        LaunchedEffect(Unit) { runCatching { run(grid, px) }.onFailure { File(out).writeText("bench failed: $it\n"); kotlin.system.exitProcess(1) } }
    }

    private suspend fun run(grid: LazyGridState, px: Float): Unit = kotlinx.coroutines.coroutineScope {
        run {
            File("$out.started").writeText("started\n")
            delay(6_000) // the artwork lands
            val frames = ArrayList<Long>()
            val slow = StringBuilder() // wall-clock end (epoch ms) and length of each frame over 10.5 ms, to line up with a profile
            val ticker = launch { var last = 0L; while (isActive) withFrameNanos {
                if (last != 0L) { frames += it - last; if (it - last > 10_500_000) slow.append("%d %.1f\n".format(System.currentTimeMillis(), (it - last) / 1e6)) }
                last = it } }
            delay(3_000)
            val idle = frames.size
            grid.animateScrollBy(px, tween(3_000, easing = LinearEasing))
            grid.animateScrollBy(-px, tween(3_000, easing = LinearEasing))
            ticker.cancel()
            fun stats(name: String, xs: List<Long>): String {
                val ms = xs.map { it / 1e6 }.sorted()
                if (ms.isEmpty()) return "$name: no frames"
                fun p(q: Double) = ms[((ms.size - 1) * q).toInt()]
                val budget = ms[ms.size / 2] * 1.5
                return "%s: %d frames, interval ms p50 %.2f p95 %.2f p99 %.2f max %.2f, over 1.5x median %d".format(
                    name, ms.size, p(.5), p(.95), p(.99), ms.last(), ms.count { it > budget })
            }
            val rt = Runtime.getRuntime()
            val report = listOf(
                stats("idle", frames.take(idle)),
                stats("scroll", frames.drop(idle)),
                "memory: heap used %d MB, process RSS see Task Manager".format((rt.totalMemory() - rt.freeMemory()) / 1_048_576),
            ).joinToString("\n")
            File(out).writeText(report + "\n")
            File("$out.slow").writeText(slow.toString())
            println(report)
            kotlin.system.exitProcess(0)
        }
    }
}
