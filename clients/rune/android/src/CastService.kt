package app.jasktv.rune

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log

/** The buttons of the notification (android.rs). */
private external fun castToggle()
private external fun castStop()

/**
 * Keeps the app running while a film goes from this device to a TV: the TV fetches every part of it from here, so without this it
 * would stop soon after the screen goes dark or another app comes to the front. It plays nothing itself. Main thread only.
 */
class CastService : Service() {
    private var wake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    @Suppress("DEPRECATION") // The lock that replaces this one works only while the screen is on.
    override fun onCreate() {
        super.onCreate()
        runCatching {
            wake = (getSystemService(Context.POWER_SERVICE) as PowerManager)
                .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "jasktv:cast").apply { setReferenceCounted(false); acquire() }
        }
        runCatching {
            wifi = (applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager)
                .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "jasktv:cast").apply { setReferenceCounted(false); acquire() }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Android ends an app whose service was started and doesn't show itself, so that comes first in any case.
        val shows = show()
        when (intent?.action) {
            TOGGLE -> runCatching { castToggle() }
            STOP -> runCatching { castStop() }
        }
        if (shows && on) {
            running = this
        } else {
            if (running === this) running = null
            stopSelf()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        if (running === this) running = null
        runCatching { wake?.release() }
        runCatching { wifi?.release() }
        super.onDestroy()
    }

    private fun show(): Boolean = runCatching {
        val note = notification()
        if (Build.VERSION.SDK_INT >= 29) startForeground(NOTE, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
        else startForeground(NOTE, note)
    }.onFailure { Log.w("jasktv-cast", "the cast only goes on while the app is open", it) }.isSuccess

    private fun notification(): Notification {
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        manager.createNotificationChannel(NotificationChannel(CHANNEL, Strings.notificationCastingChannel(this), NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) })
        val opens = PendingIntent.getActivity(this, 0, Intent(this, JaskActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        fun button(name: String, action: String, code: Int) = Notification.Action.Builder(
            null as Icon?, name,
            PendingIntent.getService(this, code, Intent(this, CastService::class.java).setAction(action), PendingIntent.FLAG_IMMUTABLE),
        ).build()
        val small = resources.getIdentifier("ic_launcher_monochrome", "drawable", packageName)
        return Notification.Builder(AppLanguage.localized(this), CHANNEL)
            .setSmallIcon(if (small != 0) small else android.R.drawable.ic_media_play)
            .setContentTitle(title.ifEmpty { "zedTV" })
            .setContentText(if (playing) Strings.castPlayingOn(this, tv) else Strings.castPausedOn(this, tv))
            .setContentIntent(opens)
            .setCategory(Notification.CATEGORY_TRANSPORT)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .addAction(button(if (playing) Strings.actionPause(this) else Strings.actionPlay(this), TOGGLE, 1))
            .addAction(button(Strings.actionStop(this), STOP, 2))
            .apply { if (Build.VERSION.SDK_INT >= 31) setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE) }
            .build()
    }

    companion object {
        private const val CHANNEL = "cast"
        private const val NOTE = 1
        private const val TOGGLE = "app.jasktv.rune.CAST_TOGGLE"
        private const val STOP = "app.jasktv.rune.CAST_STOP"

        /** The next film may begin on the TV right after one ends, and from the background a service can't be started again. */
        private const val LINGERS = 3000L

        private val main = Handler(Looper.getMainLooper())
        private var running: CastService? = null
        private var on = false

        /** This one's notification is up, or about to be: there is no other for what plays then ([PlayerService]). */
        val shows get() = on || running != null
        private var title = ""
        private var tv = ""
        private var playing = true
        private var ended: (() -> Unit)? = null
        private val end = Runnable {
            if (!on) {
                running?.stopSelf()
                running = null
                ended?.invoke()
            }
        }

        fun casting(context: Context?, title: String, tv: String, playing: Boolean) {
            this.title = title
            this.tv = tv
            this.playing = playing
            on = true
            main.removeCallbacks(end)
            val now = running
            if (now != null) {
                now.show()
            } else if (context != null) {
                // Refused when the app isn't in front: then the film goes on for as long as Android lets the app be.
                runCatching { context.startForegroundService(Intent(context, CastService::class.java)) }
                    .onFailure { Log.w("jasktv-cast", "the cast only goes on while the app is open", it) }
            }
        }

        /** [then] once the notification is gone. */
        fun ended(then: () -> Unit) {
            on = false
            ended = then
            main.removeCallbacks(end)
            main.postDelayed(end, LINGERS)
        }
    }
}
