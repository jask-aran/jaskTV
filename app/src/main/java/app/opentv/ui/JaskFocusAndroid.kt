/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.ui

import androidx.compose.foundation.gestures.ScrollableState
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import kotlin.math.abs

/**
 * Navigation sounds: a soft tick when d-pad focus lands somewhere and a warmer pop on select (res/raw/jask_nav,
 * jask_select, synthesised for jaskTV and kept quiet). Only for d-pad input ([MainActivity] reports each key), so
 * touch stays silent, and a press that goes nowhere makes no sound. Off when the system's sound effects are off.
 */
internal object JaskSounds {
    private var pool: android.media.SoundPool? = null
    private var resolver: android.content.ContentResolver? = null
    private var nav = 0
    private var select = 0
    @Volatile private var lastMoveAt = 0L
    @Volatile private var lastSelectAt = 0L

    fun attach(context: android.content.Context) {
        if (pool != null) return
        JaskFocusSounds.onFocus = ::focusLanded
        JaskFocusSounds.onPress = ::pressed
        val ctx = context.applicationContext
        resolver = ctx.contentResolver
        pool = android.media.SoundPool.Builder().setMaxStreams(3).setAudioAttributes(android.media.AudioAttributes.Builder()
            .setUsage(android.media.AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
            .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SONIFICATION).build()).build().also {
            nav = it.load(ctx, app.opentv.R.raw.jask_nav, 1)
            select = it.load(ctx, app.opentv.R.raw.jask_select, 1)
        }
    }

    private fun enabled() = runCatching {
        android.provider.Settings.System.getInt(resolver, android.provider.Settings.System.SOUND_EFFECTS_ENABLED, 1) != 0
    }.getOrDefault(true)

    /** Called for every key the activity sees, before the UI handles it. */
    fun key(event: android.view.KeyEvent) {
        if (event.action != android.view.KeyEvent.ACTION_DOWN) return
        when (event.keyCode) {
            android.view.KeyEvent.KEYCODE_DPAD_UP, android.view.KeyEvent.KEYCODE_DPAD_DOWN,
            android.view.KeyEvent.KEYCODE_DPAD_LEFT, android.view.KeyEvent.KEYCODE_DPAD_RIGHT -> lastMoveAt = event.eventTime
            android.view.KeyEvent.KEYCODE_DPAD_CENTER, android.view.KeyEvent.KEYCODE_ENTER,
            android.view.KeyEvent.KEYCODE_NUMPAD_ENTER, android.view.KeyEvent.KEYCODE_BUTTON_A -> lastSelectAt = event.eventTime
        }
    }

    private fun play(id: Int) { if (id != 0 && enabled()) pool?.play(id, 1f, 1f, 1, 0, 1f) }

    fun focusLanded() {
        if (lastMoveAt != 0L && android.os.SystemClock.uptimeMillis() - lastMoveAt < 400) { lastMoveAt = 0; play(nav) }
    }

    fun pressed() {
        if (lastSelectAt != 0L && android.os.SystemClock.uptimeMillis() - lastSelectAt < 400) { lastSelectAt = 0; play(select) }
    }
}

/**
 * Mouse wheel and trackpad scrolling (DeX, Chromebooks): vertical scrolls go to this list even
 * when the pointer is over a sideways shelf or a card, which would otherwise swallow them.
 * Sideways scrolls are left to the shelf under the pointer.
 */
internal fun Modifier.jaskWheelScroll(state: ScrollableState): Modifier = composed {
    val context = LocalContext.current
    val factor = remember(context) {
        androidx.core.view.ViewConfigurationCompat.getScaledVerticalScrollFactor(android.view.ViewConfiguration.get(context), context)
    }
    pointerInput(state, factor) {
        awaitPointerEventScope {
            while (true) {
                val event = awaitPointerEvent(PointerEventPass.Initial)
                if (event.type != PointerEventType.Scroll) continue
                val delta = event.changes.fold(Offset.Zero) { sum, change -> sum + change.scrollDelta }
                if (abs(delta.y) <= abs(delta.x)) continue
                state.dispatchRawDelta(delta.y * factor)
                event.changes.forEach { it.consume() }
            }
        }
    }
}
