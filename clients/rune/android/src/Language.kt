package app.jasktv.rune

import android.app.LocaleManager
import android.content.Context
import android.content.res.Configuration
import android.os.Build
import android.os.Handler
import android.os.LocaleList
import android.os.Looper
import java.util.Locale

/**
 * The Android side of the app's language choice (i18n.rs). The Rust app calls [JaskActivity.set_language] with its
 * effective tag; the tag is saved for background services and receivers, and [localized] gives resources, date formats
 * and shortcuts the words of that language. On Android 13+ the system's per-app locale follows the same tag.
 */
internal object AppLanguage {
    private const val PREFS = "language"
    private const val KEY = "tag"
    private val SUPPORTED = setOf("en", "es", "fr", "de", "pt-BR")
    private val systemLocale: Locale = Locale.getDefault()

    /** Canonical tag for a stored or incoming value; "auto" is the system language, unknown values are ignored. */
    private fun canonical(raw: String): String? {
        val tag = raw.trim()
        if (tag.isEmpty()) return null
        if (tag.equals("auto", ignoreCase = true)) return "auto"
        if (tag.equals("pt-BR", ignoreCase = true) || tag.equals("pt_BR", ignoreCase = true) ||
            tag.equals("pt", ignoreCase = true) || tag.lowercase(Locale.ROOT).startsWith("pt-br-")
        ) return "pt-BR"
        val primary = tag.substringBefore('-').substringBefore('_').lowercase(Locale.ROOT)
        return if (primary in SUPPORTED) primary else null
    }

    /** The saved tag, or null when Auto was never overridden or the file holds nonsense. */
    fun saved(context: Context): String? {
        val raw = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY, null) ?: return null
        return canonical(raw)?.takeIf { it != "auto" }
    }

    /** The locale used for Android's own text, track selection and notifications. */
    fun locale(context: Context): Locale {
        val tag = saved(context) ?: return systemLocale
        return Locale.forLanguageTag(tag)
    }

    /** A context whose resources follow the chosen tag; notifications, channels and shortcuts all use its strings. */
    fun localized(context: Context): Context {
        val tag = saved(context) ?: return context
        val config = Configuration(context.resources.configuration)
        config.setLocale(Locale.forLanguageTag(tag))
        return context.createConfigurationContext(config)
    }

    fun text(context: Context, id: Int): String = localized(context).getString(id)

    fun plural(context: Context, id: Int, count: Int): String = localized(context).resources.getQuantityString(id, count)

    /** Saves the Rust app's effective tag and makes Android's notifications, shortcuts and track selection follow it. */
    fun install(context: Context, raw: String) {
        val tag = canonical(raw) ?: return
        val app = context.applicationContext ?: context
        val prefs = app.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        if (tag == "auto") prefs.edit().remove(KEY).apply() else prefs.edit().putString(KEY, tag).apply()
        if (Build.VERSION.SDK_INT >= 33) {
            runCatching {
                val manager = app.getSystemService(LocaleManager::class.java)
                manager.applicationLocales = if (tag == "auto") LocaleList.getEmptyLocaleList() else LocaleList.forLanguageTags(tag)
            }
        }
        Handler(Looper.getMainLooper()).post { runCatching { AppIcon.relabel(app) } }
    }
}
