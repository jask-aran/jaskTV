package app.jasktv.rune

import android.app.AlarmManager
import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import java.io.File
import org.json.JSONObject

/** Runs the recorder for one job with the app closed; true when it ended, false if core couldn't start or failed (android.rs). */
private external fun recordWake(dir: String, job: String): Boolean

private data class PlanJob(val id: String, val at: Long, val end: Long, val action: String, val title: String)

private data class Task(val id: String, val title: String, val end: Long)

/**
 * Records a scheduled job with the app closed and the screen off. Core writes its wake plan to `core/recordings/plan.json`
 * (recordings/wake.rs): `{ "jobs": [{ "id", "at", "end", "action": "start"|"check", "title"? }] }`, times are this device's
 * milliseconds and `at`/`end` are the padded recording's start and end. From that file alone this sets one alarm for the nearest
 * job: two minutes before `at` by an exact alarm where allowed, or an hour earlier than that by an inexact one (setAndAllowWhileIdle
 * may be up to an hour late). No file, an empty one or no live job cancels the alarm and disables [RecordReceiver].
 *
 * When the alarm rings [RecordService] puts a continuing notification up first, keeps the CPU and Wi-Fi on with a partial wake lock
 * (never turning the screen on) and a high-performance Wi-Fi lock, and lets core run the job in this process on a thread of its own.
 * It stops and lets both locks go when core returns, on disk full or success, and has a deadline past the job's end in case it
 * doesn't. `specialUse` is the foreground type: Android 15 caps `dataSync` and `mediaProcessing` at six hours in twenty-four, while
 * `specialUse` covers this valid long-running use and has no such limit. Main thread only, but for the recording thread's return.
 */
class RecordService : Service() {
    private var wake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null
    private var going: Thread? = null
    private val waiting = ArrayDeque<Task>()
    private var dueEnd = 0L
    private val deadline = Runnable { stop(this) }

    override fun onBind(intent: Intent?): IBinder? = null

    @Suppress("DEPRECATION") // The lock that replaces this one works only while the screen is on.
    override fun onCreate() {
        super.onCreate()
        runCatching {
            wake = (getSystemService(Context.POWER_SERVICE) as PowerManager)
                .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "jasktv:record").apply { setReferenceCounted(false); acquire() }
        }.onFailure { Log.w(TAG, "no wake lock for a recording", it) }
        runCatching {
            wifi = (applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager)
                .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "jasktv:record").apply { setReferenceCounted(false); acquire() }
        }.onFailure { Log.w(TAG, "no Wi-Fi lock for a recording", it) }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val task = taskOf(intent)
        // Android ends an app whose service was started and doesn't show itself, so that comes first in any case.
        val shows = show(task?.title.orEmpty())
        if (!shows || task == null) {
            stop(this)
            return START_NOT_STICKY
        }
        running = this
        later(task.end)
        if (going == null) begin(task) else waiting.add(task)
        return START_NOT_STICKY
    }

    // specialUse has no six-hour limit; if Android ever ends the service anyway, let go at once.
    override fun onTimeout(startId: Int, fgsType: Int) = stop(this)

    override fun onDestroy() {
        if (running === this) running = null
        main.removeCallbacks(deadline)
        waiting.clear()
        going = null
        runCatching { wake?.release() }
        runCatching { wifi?.release() }
        wake = null
        wifi = null
        super.onDestroy()
        runCatching { arm(applicationContext) }.onFailure { Log.w(TAG, "the next recording's alarm wasn't set", it) }
    }

    private fun taskOf(intent: Intent?): Task? {
        val id = intent?.getStringExtra(JOB).orEmpty()
        if (id.isEmpty()) return null
        return Task(id, intent?.getStringExtra(TITLE).orEmpty(), intent?.getLongExtra(END, 0L) ?: 0L)
    }

    private fun show(title: String): Boolean = runCatching {
        val note = notification(this, title)
        if (Build.VERSION.SDK_INT >= 34) startForeground(NOTE, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        else startForeground(NOTE, note)
    }.onFailure { Log.w(TAG, "a recording only goes on while Android lets the app run", it) }.isSuccess

    private fun begin(task: Task) {
        val s = this
        val app = applicationContext
        going = Thread({
            val ok = runCatching {
                System.loadLibrary("jasktv_rune")
                recordWake(File(app.filesDir, "core").path, task.id)
            }.onFailure { Log.w(TAG, "a recording wasn't handed to core", it) }.getOrDefault(false)
            if (!ok) Log.w(TAG, "a recording ended without a whole file")
            main.post {
                if (running === s) {
                    val next = waiting.removeFirstOrNull()
                    if (next != null) {
                        later(next.end)
                        begin(next)
                    } else {
                        stop(s)
                    }
                }
            }
        }, "jasktv-record").apply { start() }
    }

    /** A recording that outlives its padded end by much is stopped even if core never answers. */
    private fun later(end: Long) {
        if (end <= 0L || end <= dueEnd) return
        dueEnd = end
        main.removeCallbacks(deadline)
        val wait = end + GRACE - System.currentTimeMillis()
        if (wait > 0L) main.postDelayed(deadline, wait)
    }

    companion object {
        const val TAG = "jasktv-record"
        private const val JOB = "job"
        private const val TITLE = "title"
        private const val END = "end"
        private const val NOTE = 4803
        private const val WAKE_BEFORE = 2 * 60_000L
        /// setAndAllowWhileIdle may be delivered up to an hour after its trigger on Android 12+ (AlarmManager's documentation).
        private const val INEXACT_EARLY = 3_600_000L
        private const val GRACE = 10 * 60_000L
        private const val PLAN = "core/recordings/plan.json"
        private const val FIRED = "fired|"
        private val main = Handler(Looper.getMainLooper())
        private var running: RecordService? = null

        /** The service's own end: it lets go of the phone at once. */
        private fun stop(s: RecordService) {
            if (running === s) running = null
            s.stopForeground(STOP_FOREGROUND_REMOVE)
            s.stopSelf()
        }

        private fun notification(context: Context, title: String): Notification =
            Notices.builder(context, Notices.Kind.RECORDING, title.ifEmpty { "Recording" }, if (title.isEmpty()) "Recording now" else "Recording", "library")
                .setAutoCancel(false).setOngoing(true).setOnlyAlertOnce(true).setShowWhen(false)
                .setCategory(Notification.CATEGORY_PROGRESS).setProgress(0, 0, true)
                .apply { if (Build.VERSION.SDK_INT >= 31) setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE) }
                .build()

        private fun kept(context: Context): SharedPreferences = context.getSharedPreferences("recording", Context.MODE_PRIVATE)

        private fun firedKey(j: PlanJob): String = "$FIRED${j.id}|${j.at}|${j.end}"

        /** The plan, null when there isn't one that can be read: then no alarm either way. */
        private fun plan(context: Context): List<PlanJob>? {
            val text = runCatching { File(context.filesDir, PLAN).readText() }.getOrNull() ?: return null
            val arr = runCatching { JSONObject(text).optJSONArray("jobs") }.getOrNull() ?: return null
            return (0 until arr.length()).mapNotNull { i ->
                val o = arr.optJSONObject(i) ?: return@mapNotNull null
                val id = if (o.isNull("id")) "" else o.optString("id")
                val at = o.optLong("at", 0L)
                val end = o.optLong("end", 0L)
                val action = o.optString("action", "start")
                if (id.isEmpty() || at <= 0L || end <= at || (action != "start" && action != "check")) return@mapNotNull null
                PlanJob(id, at, end, action, if (o.isNull("title")) "" else o.optString("title"))
            }
        }

        private fun exact(alarms: AlarmManager): Boolean = Build.VERSION.SDK_INT < 31 || alarms.canScheduleExactAlarms()

        private fun ring(context: Context): PendingIntent =
            PendingIntent.getBroadcast(context, 1, Intent(context, RecordReceiver::class.java).setAction(RecordReceiver.ALARM), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

        /** Whether Android wakes [RecordReceiver] after a restart or an update. Off in the manifest while there's no job. */
        private fun woken(context: Context, on: Boolean) {
            val state = if (on) PackageManager.COMPONENT_ENABLED_STATE_ENABLED else PackageManager.COMPONENT_ENABLED_STATE_DEFAULT
            val me = ComponentName(context, RecordReceiver::class.java)
            if (context.packageManager.getComponentEnabledSetting(me) != state) context.packageManager.setComponentEnabledSetting(me, state, PackageManager.DONT_KILL_APP)
        }

        /** Sets the next alarm from the plan, or cancels it and disables the receiver when there's no job. */
        fun arm(context: Context) {
            val app = context.applicationContext
            val alarms = app.getSystemService(Context.ALARM_SERVICE) as AlarmManager
            val ring = ring(app)
            val now = System.currentTimeMillis()
            val jobs = plan(app)
            val prefs = kept(app)
            if (jobs == null) {
                alarms.cancel(ring)
                woken(app, false)
                return
            }
            val live = jobs.filter { it.end > now }
            val keys = live.map(::firedKey).toSet()
            val edit = prefs.edit()
            for (key in prefs.all.keys) if (key.startsWith(FIRED) && key !in keys) edit.remove(key)
            edit.apply()
            val lead = WAKE_BEFORE + if (exact(alarms)) 0L else INEXACT_EARLY
            val next = live.filter { !prefs.contains(firedKey(it)) }
                .minWithOrNull(compareBy<PlanJob> { it.at }.thenBy { it.end }.thenBy { it.id })
            if (next == null) {
                alarms.cancel(ring)
                // A job already woken stays in the plan while it records: keep the receiver on for a restart or update.
                woken(app, live.isNotEmpty())
                return
            }
            val trigger = maxOf(next.at - lead, now)
            if (exact(alarms)) alarms.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, trigger, ring)
            else alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, trigger, ring)
            woken(app, true)
        }

        /** The alarm rang: wake core for the job now due, or look again if none is. */
        fun wake(context: Context) {
            val app = context.applicationContext
            val jobs = plan(app) ?: run { arm(app); return }
            val now = System.currentTimeMillis()
            val prefs = kept(app)
            val alarms = app.getSystemService(Context.ALARM_SERVICE) as AlarmManager
            val lead = WAKE_BEFORE + if (exact(alarms)) 0L else INEXACT_EARLY
            val due = jobs.filter { it.end > now && it.at - lead <= now && !prefs.contains(firedKey(it)) }
            val next = due.minWithOrNull(compareBy<PlanJob> { it.at }.thenBy { it.end }.thenBy { it.id })
            if (next == null) {
                arm(app)
                return
            }
            prefs.edit().putLong(firedKey(next), now).apply()
            val start = Intent(app, RecordService::class.java).putExtra(JOB, next.id).putExtra(TITLE, next.title).putExtra(END, next.end)
            runCatching { app.startForegroundService(start) }.onFailure { Log.w(TAG, "a recording couldn't be started in the background", it) }
            arm(app)
        }

        /** A restart or an update starts again for a job that was under way, not only the ones still to come. */
        fun forget(context: Context) {
            val prefs = kept(context)
            val edit = prefs.edit()
            for (key in prefs.all.keys) if (key.startsWith(FIRED)) edit.remove(key)
            edit.apply()
        }
    }
}

/** The recording alarm, and what sets it again: a restart, an update, or a clock or time zone that changed. */
class RecordReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.applicationContext
        runCatching {
            if (intent.action == ALARM) {
                RecordService.wake(app)
            } else {
                if (intent.action == Intent.ACTION_BOOT_COMPLETED || intent.action == Intent.ACTION_MY_PACKAGE_REPLACED) RecordService.forget(app)
                RecordService.arm(app)
            }
        }.onFailure { Log.w(RecordService.TAG, "${intent.action}", it) }
    }

    companion object {
        const val ALARM = "app.jasktv.rune.RECORD"
    }
}
