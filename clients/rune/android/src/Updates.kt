package app.jasktv.rune

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import java.io.File
import kotlin.concurrent.thread

/** What the installer said, for Settings (updates.rs): empty where somebody only said no. */
external fun updateSaid(why: String)

/** Hands a newer version of the app, fetched and checked by updates.rs, to Android's installer: it asks, and only takes one signed with this app's key. */
object Updates {
    fun install(context: Context, path: String) {
        thread {
            runCatching {
                if (!context.packageManager.canRequestPackageInstalls()) {
                    // The switch for it, once. Some TVs have no page for one app.
                    val page = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${context.packageName}")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    val opened = runCatching { context.startActivity(page) }.isSuccess
                    updateSaid(if (opened) "Allow zedTV to install apps, then try again." else "In the device’s settings, allow zedTV to install unknown apps, then try again.")
                    return@thread
                }
                val file = File(path)
                val installer = context.packageManager.packageInstaller
                installer.mySessions.forEach { runCatching { installer.abandonSession(it.sessionId) } }
                val id = installer.createSession(PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply { setAppPackageName(context.packageName); setSize(file.length()) })
                installer.openSession(id).use { session ->
                    session.openWrite("zedTV.apk", 0, file.length()).use { out -> file.inputStream().use { it.copyTo(out, 1 shl 17) }; session.fsync(out) }
                    val flags = PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0)
                    session.commit(PendingIntent.getBroadcast(context, id, Intent(context, UpdateReceiver::class.java), flags).intentSender)
                }
            }.onFailure { Log.w("jaskTV", "the update wasn't handed over", it); updateSaid("Android didn’t take it.") }
        }
    }
}

class UpdateReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                @Suppress("DEPRECATION") val ask = intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT) ?: return
                runCatching { context.startActivity(ask.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }.onFailure { runCatching { updateSaid("Android didn’t ask about it. Try again.") } }
            }
            PackageInstaller.STATUS_SUCCESS -> Unit
            // The app may have been closed meanwhile, and its library with it.
            else -> {
                Log.w("jaskTV", "the update wasn't installed: $status ${intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)}")
                runCatching { updateSaid(when (status) {
                    PackageInstaller.STATUS_FAILURE_ABORTED -> ""
                    PackageInstaller.STATUS_FAILURE_STORAGE -> "There isn’t enough room for it."
                    PackageInstaller.STATUS_FAILURE_CONFLICT -> "This zedTV wasn’t signed with the same key, so it can’t be updated. Remove it and install it from the website."
                    else -> "Android didn’t install it."
                }) }
            }
        }
    }
}
