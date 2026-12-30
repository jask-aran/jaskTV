package app.jasktv.rune

import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.drawable.Icon
import android.net.Uri
import android.util.Log
import java.io.File
import org.json.JSONObject

/**
 * What the phone offers when zedTV's icon is held: the title watched last, Live TV, Search and Remote (app_icon.rs says which).
 * Each opens the app at a page, by the same links as a notification, and starts nothing. All four are set from here rather than
 * in the manifest: those would come before the title, and close the app that is open to start it afresh. Main thread only.
 */
internal object AppIcon {
    private const val TAG = "jasktv-icon"
    private const val TITLE = "title"

    fun offer(context: Context, o: JSONObject) {
        val manager = context.getSystemService(ShortcutManager::class.java) ?: return
        val title = o.optJSONObject("title")
        val open = title?.optString("open").orEmpty()
        val poster = if (title?.optBoolean("picture") == true) poster(context) else null
        // Its poster comes a moment later: the one that is there from before stays until then.
        val there = manager.dynamicShortcuts
        if (title != null && poster == null && there.size == (if (o.optBoolean("remote")) 4 else 3) && there.any { it.id == TITLE && it.intent?.data == link(open) }) return
        if (title == null) forget(context, manager) else runCatching { manager.enableShortcuts(listOf(TITLE)) }
        val all = listOfNotNull(
            title?.let { entry(context, TITLE, it.optString("name"), open, poster ?: icon(context, "ic_open_title")) },
            entry(context, "live", Strings.shortcutLiveTv(context), "live", icon(context, "ic_open_live")),
            entry(context, "search", Strings.shortcutSearch(context), "search", icon(context, "ic_open_search")),
            if (o.optBoolean("remote")) entry(context, "remote", Strings.shortcutRemote(context), "remote", icon(context, "ic_open_remote")) else null,
        )
        manager.dynamicShortcuts = all.take(manager.maxShortcutCountPerActivity).mapIndexed { i, s -> s.setRank(i).build() }
    }

    /** One that was put on the home screen by itself stays there, so it loses its title and stops working until there is another. */
    private fun forget(context: Context, manager: ShortcutManager) {
        runCatching {
            if (manager.pinnedShortcuts.none { it.id == TITLE && it.isEnabled }) return
            manager.updateShortcuts(listOf(entry(context, TITLE, "zedTV", "home", icon(context, "ic_open_title")).build()))
            manager.disableShortcuts(listOf(TITLE), Strings.shortcutNothingWatched(context))
        }.onFailure { Log.w(TAG, "the title may still be on the home screen", it) }
    }

    /** Keeps the static shortcuts' labels in the chosen language; the title shortcut keeps its title and poster. */
    fun relabel(context: Context) {
        val manager = context.getSystemService(ShortcutManager::class.java) ?: return
        val old = manager.dynamicShortcuts
        if (old.isEmpty()) return
        val ranks = old.associate { it.id to it.rank }
        val updated = buildList {
            if ("live" in ranks) add(entry(context, "live", Strings.shortcutLiveTv(context), "live", icon(context, "ic_open_live")).setRank(ranks.getValue("live")).build())
            if ("search" in ranks) add(entry(context, "search", Strings.shortcutSearch(context), "search", icon(context, "ic_open_search")).setRank(ranks.getValue("search")).build())
            if ("remote" in ranks) add(entry(context, "remote", Strings.shortcutRemote(context), "remote", icon(context, "ic_open_remote")).setRank(ranks.getValue("remote")).build())
        }
        if (updated.isNotEmpty()) manager.updateShortcuts(updated)
    }

    private fun link(open: String): Uri = Uri.parse("jasktv://open/$open")

    private fun entry(context: Context, id: String, name: String, open: String, icon: Icon): ShortcutInfo.Builder {
        val label = name.ifBlank { "zedTV" }
        return ShortcutInfo.Builder(context, id).setShortLabel(label).setLongLabel(label).setIcon(icon)
            .setIntent(Intent(Intent.ACTION_VIEW, link(open), context, JaskActivity::class.java))
    }

    private fun icon(context: Context, name: String): Icon =
        Icon.createWithResource(context, context.resources.getIdentifier(name, "drawable", context.packageName).takeIf { it != 0 } ?: android.R.drawable.ic_menu_view)

    /** A launcher shows the middle two thirds of an icon, which is as wide as a poster of its height. */
    private fun poster(context: Context): Icon? = runCatching {
        val file = File(context.filesDir, "icon-title")
        val bytes = file.readBytes()
        file.delete()
        val picture = BitmapFactory.decodeByteArray(bytes, 0, bytes.size) ?: return@runCatching null
        val whole = Bitmap.createBitmap(324, 324, Bitmap.Config.ARGB_8888)
        Canvas(whole).apply {
            drawColor(Color.BLACK)
            drawBitmap(picture, null, Rect(54, 0, 270, 324), Paint(Paint.FILTER_BITMAP_FLAG))
        }
        picture.recycle()
        Icon.createWithAdaptiveBitmap(whole)
    }.getOrNull()
}
