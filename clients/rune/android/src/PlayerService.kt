package app.jasktv.rune

import android.app.AppOpsManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.PictureInPictureParams
import android.app.RemoteAction
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.drawable.Icon
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import android.util.Rational

/** A button, by the numbers of outside.rs `press`; [at] in ms, for the seek bar. */
private external fun playerButton(button: Int, at: Long)

/** The app is out of sight. True when what plays goes on (outside.rs `gone`). */
private external fun playerGone(closed: Boolean): Boolean

/** The app is in sight again; whether Android lets it show a picture in picture. */
private external fun playerBack(picture: Boolean)

/** What the app does while it plays, for as long as nothing draws it. */
private external fun playerTick()

/**
 * What plays in the app, for the rest of the phone: the media controls in the notifications and on the lock screen, a headset's
 * buttons, and the buttons of the little window. While it plays with the app out of sight this also keeps the phone from
 * sleeping. It plays nothing itself: that is [ExoHost]. Never on a TV, which has [TvVoice], and not while [CastService] has a film to look after.
 * Main thread only.
 */
class PlayerService : Service() {
    private var session: MediaSession? = null
    private var wake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    @Suppress("DEPRECATION") // The lock that replaces this one works only while the screen is on.
    override fun onCreate() {
        super.onCreate()
        runCatching {
            session = MediaSession(this, "jaskTV").apply {
                setSessionActivity(opens())
                setCallback(Buttons(), main)
                isActive = true
            }
        }.onFailure { Log.w(TAG, "no media session", it) }
        runCatching {
            wake = (getSystemService(Context.POWER_SERVICE) as PowerManager)
                .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "jasktv:player").apply { setReferenceCounted(false) }
            wifi = (applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager)
                .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "jasktv:player").apply { setReferenceCounted(false) }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Android ends an app whose service was started and doesn't show itself, so that comes first in any case.
        val shows = show()
        intent?.action?.toIntOrNull()?.let { press(it) }
        if (shows && wanted()) {
            running = this
            // It may have changed while this was on its way.
            tell()
        } else {
            if (running === this) running = null
            stopSelf()
        }
        return START_NOT_STICKY
    }

    /** The app was swiped away from the recent ones: that ends it. */
    override fun onTaskRemoved(rootIntent: Intent?) {
        press(STOP)
        stopSelf()
    }

    override fun onDestroy() {
        if (running === this) running = null
        runCatching { wake?.release() }
        runCatching { wifi?.release() }
        runCatching { session?.isActive = false; session?.release() }
        session = null
        super.onDestroy()
    }

    private fun hold(on: Boolean) {
        runCatching { wake?.let { if (on != it.isHeld) { if (on) it.acquire() else it.release() } } }
        runCatching { wifi?.let { if (on != it.isHeld) { if (on) it.acquire() else it.release() } } }
    }

    private fun tell() {
        val now = now ?: return
        hold(now.going && away)
        val s = session ?: return
        runCatching {
            s.setMetadata(
                MediaMetadata.Builder()
                    .putString(MediaMetadata.METADATA_KEY_TITLE, now.title)
                    .putString(MediaMetadata.METADATA_KEY_ARTIST, now.detail)
                    .putLong(MediaMetadata.METADATA_KEY_DURATION, if (now.seeks) now.length else -1L)
                    .apply { picture?.let { putBitmap(MediaMetadata.METADATA_KEY_ART, it) } }
                    .build(),
            )
            val state = asState(now)
            // Android 13 and later draw the buttons from here rather than from the notification.
            if (now.seeks) {
                state.addCustomAction(BACK.toString(), Strings.actionBack10Seconds(this), drawable(this, "ic_player_back"))
                state.addCustomAction(FORWARD.toString(), Strings.actionForward10Seconds(this), drawable(this, "ic_player_forward"))
            }
            state.addCustomAction(STOP.toString(), Strings.actionStop(this), drawable(this, "ic_player_stop"))
            s.setPlaybackState(state.build())
        }.onFailure { Log.w(TAG, "the media controls weren't told", it) }
    }

    private fun show(): Boolean = runCatching {
        val note = notification()
        if (Build.VERSION.SDK_INT >= 29) startForeground(NOTE, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
        else startForeground(NOTE, note)
    }.onFailure { Log.w(TAG, "it only plays while the app is open", it) }.isSuccess

    private fun opens(): PendingIntent =
        PendingIntent.getActivity(this, 20, Intent(this, JaskActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

    private fun notification(): Notification {
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        manager.createNotificationChannel(NotificationChannel(CHANNEL, Strings.notificationPlayingChannel(this), NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) })
        val now = now ?: Now()
        val buttons = buttons(this, now, stop = true)
        val small = resources.getIdentifier("ic_launcher_monochrome", "drawable", packageName)
        return Notification.Builder(AppLanguage.localized(this), CHANNEL)
            .setSmallIcon(if (small != 0) small else android.R.drawable.ic_media_play)
            .setLargeIcon(picture)
            .setContentTitle(now.title.ifEmpty { "zedTV" })
            .setContentText(now.detail)
            .setContentIntent(opens())
            .setCategory(Notification.CATEGORY_TRANSPORT)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOngoing(now.going)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setStyle(Notification.MediaStyle().setMediaSession(session?.sessionToken).setShowActionsInCompactView(*IntArray(minOf(3, buttons.size)) { it }))
            .apply {
                for (b in buttons) addAction(Notification.Action.Builder(Icon.createWithResource(this@PlayerService, b.icon), b.name, b.intent).build())
                if (Build.VERSION.SDK_INT >= 31) setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
            }
            .build()
    }

    /** What the rest of the device asks for. */
    internal open class Buttons : MediaSession.Callback() {
        override fun onPlay() = press(PLAY)
        override fun onPause() = press(PAUSE)
        override fun onStop() = press(STOP)
        override fun onSkipToNext() = press(NEXT)
        override fun onFastForward() = press(FORWARD)
        override fun onRewind() = press(BACK)
        override fun onSeekTo(pos: Long) = press(SEEK, pos)
        override fun onCustomAction(action: String, extras: Bundle?) { action.toIntOrNull()?.let { press(it) } }
    }

    /** outside.rs `Now`, in ms; [told] is when, on the clock [PlaybackState] counts by. */
    internal data class Now(
        val title: String = "", val detail: String = "", val going: Boolean = false, val live: Boolean = false, val next: Boolean = false,
        val seeks: Boolean = false, val shrinks: Boolean = false, val aspect: Int = 1778, val speed: Float = 1f,
        val at: Long = 0, val length: Long = 0, val told: Long = 0,
    )

    private class Button(val name: String, val icon: Int, val intent: PendingIntent)

    companion object {
        private const val TAG = "jasktv-player"
        private const val CHANNEL = "player"
        private const val NOTE = 2

        // outside.rs `press`.
        private const val PLAY = 0
        private const val PAUSE = 1
        private const val TOGGLE = 2
        private const val BACK = 3
        private const val FORWARD = 4
        private const val NEXT = 5
        private const val STOP = 6
        private const val SEEK = 7

        /** Paused this long with the app out of sight, it goes: the other devices no longer count it as watching then either (core's logins.rs). */
        private const val PAUSED_FOR = 15 * 60_000L

        private val main = Handler(Looper.getMainLooper())
        private var running: PlayerService? = null
        private var now: Now? = null
        private var picture: Bitmap? = null

        /** The app is out of sight (the little window counts as in sight). */
        private var away = false
        private var pausedSince = 0L
        private var letGo = false

        private fun wanted() = now != null && !letGo && !CastService.shows

        private fun press(button: Int, at: Long = 0) {
            letGo = false
            runCatching { playerButton(button, at) }
            // What came of it shows once the player has done it.
            if (away) tickIn(400)
        }

        private fun drawable(context: Context, name: String): Int =
            context.resources.getIdentifier(name, "drawable", context.packageName).takeIf { it != 0 } ?: android.R.drawable.ic_media_play

        /** The three in the middle first, which is what there is room for. */
        private fun buttons(context: Context, now: Now, stop: Boolean): List<Button> {
            fun button(code: Int, name: String, icon: String) = Button(name, drawable(context, icon), PendingIntent.getService(
                context, 20 + code, Intent(context, PlayerService::class.java).setAction(code.toString()), PendingIntent.FLAG_IMMUTABLE,
            ))
            return buildList {
                if (now.seeks) add(button(BACK, Strings.actionBack10Seconds(context), "ic_player_back"))
                add(if (now.going) button(TOGGLE, Strings.actionPause(context), "ic_player_pause") else button(TOGGLE, Strings.actionPlay(context), "ic_player_play"))
                if (now.seeks) add(button(FORWARD, Strings.actionForward10Seconds(context), "ic_player_forward"))
                if (stop && now.next) add(button(NEXT, Strings.actionNextEpisode(context), "ic_player_next"))
                if (stop) add(button(STOP, Strings.actionStop(context), "ic_player_stop"))
            }
        }

        /** What plays changed (outside.rs `sync`); empty when nothing does any more. */
        fun nowPlaying(activity: JaskActivity?, text: String) {
            val was = now
            now = read(text)
            if (now == null) picture = null
            if (now?.going == true) { pausedSince = 0; letGo = false } else if (was?.going != false) pausedSince = SystemClock.elapsedRealtime()
            show(activity, shown = was?.copy(at = 0, length = 0, told = 0) != now?.copy(at = 0, length = 0, told = 0))
            if (away && now?.going == true && was?.going != true) tickIn(TICK)
        }

        /** What can be asked for, and where it is. */
        internal fun asState(now: Now): PlaybackState.Builder {
            var can = PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or PlaybackState.ACTION_PLAY_PAUSE or PlaybackState.ACTION_STOP
            if (now.seeks) can = can or PlaybackState.ACTION_SEEK_TO or PlaybackState.ACTION_FAST_FORWARD or PlaybackState.ACTION_REWIND
            if (now.next) can = can or PlaybackState.ACTION_SKIP_TO_NEXT
            return PlaybackState.Builder().setActions(can).setState(
                if (now.going) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED,
                if (now.seeks) now.at else PlaybackState.PLAYBACK_POSITION_UNKNOWN,
                if (now.going) now.speed else 0f, now.told,
            )
        }

        internal fun read(text: String): Now? {
            val f = text.split('\n')
            if (f.size < 7) return null
            fun flag(i: Int) = f[2].getOrNull(i) == '1'
            return Now(
                f[0], f[1], flag(0), flag(1), flag(2), flag(3), flag(4), f[3].toIntOrNull() ?: 1778, (f[4].toIntOrNull() ?: 1000) / 1000f,
                f[5].toLongOrNull() ?: 0, f[6].toLongOrNull() ?: 0, SystemClock.elapsedRealtime(),
            )
        }

        /** Its picture, as it came from the server; empty for none. Any thread. */
        fun nowPicture(activity: JaskActivity?, bytes: ByteArray) {
            val bitmap = if (bytes.isEmpty()) null else runCatching { BitmapFactory.decodeByteArray(bytes, 0, bytes.size) }.getOrNull()
            main.post {
                picture = bitmap
                show(activity, shown = true)
            }
        }

        /** Shows what there is to show, or nothing: at once after a cast begins or ends, too. */
        fun show(activity: JaskActivity?, shown: Boolean) {
            if (shown) activity?.applyPicture()
            val service = running
            if (!wanted()) {
                service?.stopSelf()
                running = null
            } else if (service != null) {
                if (shown) service.show()
                service.tell()
            } else if (activity != null) {
                // Refused when the app isn't in front: then it plays for as long as Android lets the app be.
                runCatching { activity.startForegroundService(Intent(activity, PlayerService::class.java)) }
                    .onFailure { Log.w(TAG, "it only plays while the app is open", it) }
            }
        }

        // ---- The little window ----

        /** Whether going to another app has the film shrink to one (outside.rs `Leaving::shrinks`). */
        fun shrinks(): Boolean = now?.shrinks == true

        fun shape(context: Context, params: PictureInPictureParams.Builder) {
            val now = now ?: return
            // Android refuses a shape beyond these.
            params.setAspectRatio(Rational(now.aspect.coerceIn(420, 2390), 1000))
            params.setActions(buttons(context, now, stop = false).map { RemoteAction(Icon.createWithResource(context, it.icon), it.name, it.name, it.intent) })
        }

        /** Android's own switch for it, under the app's special access. */
        private fun allowed(context: Context): Boolean = runCatching {
            val ops = context.getSystemService(Context.APP_OPS_SERVICE) as AppOpsManager
            @Suppress("DEPRECATION")
            val mode = ops.checkOpNoThrow(AppOpsManager.OPSTR_PICTURE_IN_PICTURE, android.os.Process.myUid(), context.packageName)
            mode != AppOpsManager.MODE_IGNORED && mode != AppOpsManager.MODE_ERRORED
        }.getOrDefault(true)

        // ---- In sight and out of it ----

        private const val TICK = 1000L
        private const val TICK_PAUSED = 5000L
        private val tick = Runnable {
            if (away) {
                runCatching { playerTick() }
                val paused = pausedSince != 0L && SystemClock.elapsedRealtime() - pausedSince > PAUSED_FOR
                if (paused) {
                    letGo = true
                    show(null, shown = false)
                } else if (now != null) {
                    tickIn(if (now?.going == true) TICK else TICK_PAUSED)
                }
            }
        }

        private fun tickIn(ms: Long) {
            main.removeCallbacks(tick)
            main.postDelayed(tick, ms)
        }

        /** The app stopped, or its little window was [closed]. */
        fun gone(tv: Boolean, closed: Boolean) {
            runCatching { playerGone(closed) }
            if (tv) return
            away = true
            running?.tell()
            tickIn(TICK)
        }

        fun back(activity: JaskActivity) {
            runCatching { playerBack(allowed(activity)) }
            away = false
            letGo = false
            main.removeCallbacks(tick)
            show(activity, shown = false)
        }
    }
}
