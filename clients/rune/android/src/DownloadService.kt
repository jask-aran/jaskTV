package app.jasktv.rune

import android.app.Notification
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import org.json.JSONObject

/**
 * Keeps the app running while a download comes in: core fetches it, in this process, so without this it stops soon after the app is
 * left, and goes on when it's opened again. A phone's only (Notices.kt says when), and it fetches nothing itself. Main thread only.
 */
class DownloadService : Service() {
    private var wake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Android ends an app whose service was started and doesn't show itself, so that comes first in any case.
        val shows = show()
        if (shows && now != null) {
            running = this
            hold()
        } else {
            stop(this)
        }
        return START_NOT_STICKY
    }

    /** Android 15 lets such a service run six hours in a day. The rest comes when the app is opened. */
    override fun onTimeout(startId: Int, fgsType: Int) = stop(this)

    override fun onDestroy() {
        if (running === this) running = null
        runCatching { wake?.release() }
        runCatching { wifi?.release() }
        super.onDestroy()
    }

    /** The phone stays awake only while something comes in, not while it waits its turn. */
    @Suppress("DEPRECATION") // The lock that replaces this one works only while the screen is on.
    private fun hold() {
        val on = now?.optBoolean("waits") == false
        runCatching {
            val w = wake ?: (getSystemService(Context.POWER_SERVICE) as PowerManager)
                .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "jasktv:download").apply { setReferenceCounted(false) }.also { wake = it }
            if (on) w.acquire() else w.release()
        }
        runCatching {
            val w = wifi ?: (applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager)
                .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "jasktv:download").apply { setReferenceCounted(false) }.also { wifi = it }
            if (on) w.acquire() else w.release()
        }
    }

    private fun show(): Boolean = runCatching {
        val note = notification(this, now ?: JSONObject())
        if (Build.VERSION.SDK_INT >= 29) startForeground(NOTE, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC) else startForeground(NOTE, note)
    }.onFailure { Log.w(Notices.TAG, "a download only goes on while the app is open", it) }.isSuccess

    companion object {
        /** Its notification, apart from any other service's. */
        private const val NOTE = 4802

        /** One that can't go on now (something plays from its playlist) is waited for this long. */
        private const val WAITS = 10 * 60_000L

        private val main = Handler(Looper.getMainLooper())
        private var running: DownloadService? = null
        private var now: JSONObject? = null
        private val gaveUp = Runnable { running?.let(::stop) }

        /** The service's own end: it lets go of the phone at once. */
        private fun stop(s: DownloadService) {
            if (running === s) running = null
            s.stopForeground(STOP_FOREGROUND_REMOVE)
            s.stopSelf()
        }

        /** What is being saved, as core tells it, or null for nothing (notices.rs `listen`). */
        fun saving(context: Context, what: JSONObject?) {
            val waited = now?.optBoolean("waits") == true
            now = what
            val waits = what?.optBoolean("waits") == true
            if (!waits || !waited) main.removeCallbacks(gaveUp)
            if (waits && !waited) main.postDelayed(gaveUp, WAITS)
            val s = running
            if (what == null) {
                s?.let(::stop)
            } else if (s != null) {
                s.hold()
                s.show()
            } else if (!waits) {
                // Refused when the app isn't in front: then it comes in for as long as Android lets the app be.
                runCatching { context.startForegroundService(Intent(context, DownloadService::class.java)) }
                    .onFailure { Log.w(Notices.TAG, "a download only goes on while the app is open", it) }
            }
        }

        private fun notification(context: Context, o: JSONObject): Notification {
            val percent = if (o.isNull("percent")) -1 else o.optInt("percent", -1)
            val more = o.optInt("more")
            val words = listOfNotNull(
                if (o.optBoolean("waits")) Strings.downloadWaiting(context) else if (percent >= 0) Strings.downloadProgress(context, percent.toString()) else Strings.downloadDownloading(context),
                if (more > 0) Strings.downloadMoreAfter(context, more) else null,
            ).joinToString(", ")
            return Notices.builder(context, Notices.Kind.DOWNLOAD, o.optString("title").ifEmpty { Strings.notificationDownloads(context) }, words, "library")
                .setAutoCancel(false).setOngoing(true).setOnlyAlertOnce(true).setShowWhen(false).setCategory(Notification.CATEGORY_PROGRESS)
                .setProgress(if (o.optBoolean("waits")) 0 else 100, maxOf(percent, 0), percent < 0 && !o.optBoolean("waits"))
                .apply { if (Build.VERSION.SDK_INT >= 31) setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE) }
                .build()
        }
    }
}
