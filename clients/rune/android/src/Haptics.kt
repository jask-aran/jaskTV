package app.jasktv.rune

import android.content.Context
import android.os.Build
import android.os.VibrationAttributes
import android.os.VibrationEffect
import android.os.VibrationEffect.Composition.PRIMITIVE_CLICK
import android.os.VibrationEffect.Composition.PRIMITIVE_TICK
import android.os.Vibrator
import android.os.VibratorManager
import android.view.HapticFeedbackConstants
import android.view.View
import androidx.annotation.RequiresApi

/**
 * What each word of src/haptics.rs feels like. Which one is said, and whether any is, is decided there. Main thread only.
 *
 * Most are Android's own, which each phone's maker has tuned. The pairs that have to be told apart (on and off, done and
 * refused) are two or three small knocks where the phone can place them, and Android's own elsewhere. Both kinds follow the
 * phone's setting for touch feedback, and none is longer than a quarter of a second.
 */
internal object Haptics {
    // In the order of haptics.rs `Feel`.
    private const val TICK = 0
    private const val KEY = 1
    private const val PRESS = 2
    private const val ON = 3
    private const val OFF = 4
    private const val HOLD = 5
    private const val EDGE = 6
    private const val DONE = 7
    private const val REFUSED = 8

    fun say(view: View, word: Int, light: Boolean) {
        if (Build.VERSION.SDK_INT >= 33 && runCatching { Knocks.play(view.context, word, light) }.getOrDefault(false)) return
        view.performHapticFeedback(plain(word, light))
    }

    private fun plain(word: Int, light: Boolean): Int {
        val new = Build.VERSION.SDK_INT >= 34
        val answers = Build.VERSION.SDK_INT >= 30
        return when (word) {
            TICK -> if (new) HapticFeedbackConstants.SEGMENT_TICK else HapticFeedbackConstants.CLOCK_TICK
            // Not KEYBOARD_TAP, which goes quiet with the keyboard's own setting.
            KEY -> HapticFeedbackConstants.CONTEXT_CLICK
            PRESS -> if (light) HapticFeedbackConstants.CONTEXT_CLICK else HapticFeedbackConstants.VIRTUAL_KEY
            ON -> if (new) HapticFeedbackConstants.TOGGLE_ON else HapticFeedbackConstants.VIRTUAL_KEY
            OFF -> if (new) HapticFeedbackConstants.TOGGLE_OFF else HapticFeedbackConstants.CLOCK_TICK
            HOLD -> if (light) HapticFeedbackConstants.VIRTUAL_KEY else HapticFeedbackConstants.LONG_PRESS
            EDGE -> if (new) HapticFeedbackConstants.GESTURE_THRESHOLD_ACTIVATE else HapticFeedbackConstants.CONTEXT_CLICK
            DONE -> if (answers) HapticFeedbackConstants.CONFIRM else HapticFeedbackConstants.VIRTUAL_KEY
            REFUSED -> if (answers) HapticFeedbackConstants.REJECT else HapticFeedbackConstants.LONG_PRESS
            else -> HapticFeedbackConstants.CLOCK_TICK
        }
    }

    /** Android 13 is the first that lets an app's own effect follow the setting for touch feedback. */
    @RequiresApi(33)
    private object Knocks {
        private var vibrator: Vibrator? = null
        private var asked = false
        private val touch = VibrationAttributes.createForUsage(VibrationAttributes.USAGE_TOUCH)

        /** False where the word has no knocks, or the phone can't place them. */
        fun play(context: Context, word: Int, light: Boolean): Boolean {
            if (word != ON && word != OFF && word != DONE && word != REFUSED) return false
            if (!asked) {
                asked = true
                vibrator = context.applicationContext.getSystemService(VibratorManager::class.java)?.defaultVibrator
                    ?.takeIf { it.areAllPrimitivesSupported(PRIMITIVE_TICK, PRIMITIVE_CLICK) }
            }
            val v = vibrator ?: return false
            val much = if (light) 0.6f else 1f
            val c = VibrationEffect.startComposition()
            when (word) {
                // Up into place, and falling out of it.
                ON -> c.addPrimitive(PRIMITIVE_TICK, 0.5f * much).addPrimitive(PRIMITIVE_CLICK, 0.9f * much, 40)
                OFF -> c.addPrimitive(PRIMITIVE_CLICK, 0.6f * much).addPrimitive(PRIMITIVE_TICK, 0.35f * much, 40)
                // Three steps up; two knocks alike.
                DONE -> c.addPrimitive(PRIMITIVE_TICK, 0.4f * much).addPrimitive(PRIMITIVE_TICK, 0.7f * much, 50).addPrimitive(PRIMITIVE_CLICK, much, 50)
                else -> c.addPrimitive(PRIMITIVE_CLICK, much).addPrimitive(PRIMITIVE_CLICK, much, 70)
            }
            v.vibrate(c.compose(), touch)
            return true
        }
    }
}
