package app.jasktv.rune

import android.Manifest
import android.app.Activity
import android.app.ActivityManager
import android.app.AlarmManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.RemoteInput
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.system.Os
import android.util.Log
import java.io.File
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.util.Date
import org.json.JSONObject

/** Reads the sports schedules again and writes the plan anew; whether it changed (android.rs). Core isn't started. */
private external fun noticesRefresh(dir: String): Boolean

/** Sends a TV what was typed (UTF-8) for its box. 0: sent. 1: the box isn't open any more. 2: the TV can't be reached. It waits. */
private external fun typingReply(device: String, field: String, text: ByteArray): Int

/**
 * What a phone tells its owner. Core writes what is to come into one file, `core/notices.json` (rust/core/src/notices.rs): only
 * what the profile this phone is on asked for. From that file alone this sets one alarm, and shows what is due when it rings, so it
 * works with the app closed and after a restart. A few times a day [NoticeJob] has the times read again: games get moved.
 *
 * None of it runs on a TV. Main thread only, but for [hear] and the job's own.
 */
object Notices {
    const val TAG = "jasktv-notices"
    const val ALARM = "app.jasktv.rune.NOTICE"
    private const val JOB = 4801
    private const val ASK = 4713
    private const val HOUR = 3_600_000L

    /** The kinds, one to one with the switches in Settings. */
    enum class Kind(val channel: String, val importance: Int, val silent: Boolean) {
        GAME("games", NotificationManager.IMPORTANCE_HIGH, false),
        PROGRAMME("programmes", NotificationManager.IMPORTANCE_HIGH, false),
        EPISODE("episodes", NotificationManager.IMPORTANCE_LOW, true),
        // Someone at the TV picked this phone and waits, so it shows over what is on. Without a sound, but it can be felt.
        TYPING("typing-asked", NotificationManager.IMPORTANCE_HIGH, true),
        DOWNLOAD("downloads", NotificationManager.IMPORTANCE_LOW, true),
        RECORDING("recordings", NotificationManager.IMPORTANCE_LOW, true);

        fun title(context: Context): String = when (this) {
            GAME -> Strings.notificationGames(context)
            PROGRAMME -> Strings.notificationProgrammes(context)
            EPISODE -> Strings.notificationEpisodes(context)
            TYPING -> Strings.notificationTyping(context)
            DOWNLOAD -> Strings.notificationDownloads(context)
            RECORDING -> Strings.notificationRecordings(context)
        }
    }

    private val main = Handler(Looper.getMainLooper())

    fun isTv(context: Context): Boolean =
        (context.resources.configuration.uiMode and Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_TELEVISION ||
            context.packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK)

    /** What the app says (notices.rs `tell`); any thread. */
    fun hear(context: Context?, activity: Activity?, what: String, text: String) {
        val app = context ?: return
        main.post {
            runCatching {
                // Recording's wake plan is not the phone's notifications, so it is read on a TV too.
                if (what == "recording") { RecordService.arm(app); return@runCatching }
                if (isTv(app)) { if (what == "plan") RecordService.arm(app); return@runCatching }
                when (what) {
                    "plan" -> look(app)
                    "ask" -> activity?.let { ask(it, false) }
                    "allow" -> activity?.let { ask(it, true) }
                    "typing" -> typing(app, if (text.isEmpty()) null else JSONObject(text))
                    "saving" -> DownloadService.saving(app, if (text.isEmpty()) null else JSONObject(text))
                    "saved" -> saved(app, JSONObject(text))
                    "icon" -> AppIcon.offer(app, JSONObject(text))
                }
            }.onFailure { Log.w(TAG, what, it) }
        }
    }

    fun manager(context: Context) = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
    private fun kept(context: Context): SharedPreferences = context.getSharedPreferences("notices", Context.MODE_PRIVATE)

    fun allowed(context: Context): Boolean = manager(context).areNotificationsEnabled()

    /** Whether the app is what the person is looking at. It shows its own word of a start then, over whatever page is open. */
    fun inFront(): Boolean = ActivityManager.RunningAppProcessInfo().let {
        ActivityManager.getMyMemoryState(it)
        it.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND
    }

    /**
     * Android's question, when something is asked for that needs it. It is put twice at most: after that only its own settings can
     * change the answer, so `there` opens those (the button in Settings; a bell never does).
     */
    private fun ask(activity: Activity, there: Boolean) {
        if (allowed(activity)) return
        val p = Manifest.permission.POST_NOTIFICATIONS
        val refused = activity.checkSelfPermission(p) != PackageManager.PERMISSION_GRANTED
        val asked = kept(activity).getBoolean("asked", false)
        if (Build.VERSION.SDK_INT >= 33 && refused && (!there || !asked || activity.shouldShowRequestPermissionRationale(p))) {
            kept(activity).edit().putBoolean("asked", true).apply()
            activity.requestPermissions(arrayOf(p), ASK)
        } else if (there) {
            activity.startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, activity.packageName))
        }
    }

    // ---- what is to come -----------------------------------------------------------------------------------------------------

    private class Entry(val id: String, val kind: Kind, val at: Long, val until: Long, val title: String, val text: String, val open: String)

    private fun entry(o: JSONObject): Entry? {
        val kind = when (o.optString("kind")) { "game" -> Kind.GAME; "programme" -> Kind.PROGRAMME; "episode" -> Kind.EPISODE; else -> return null }
        val zone = ZoneId.systemDefault()
        var at = o.optLong("at")
        // An air date is told that evening, where the phone is.
        if (!o.isNull("day")) runCatching { at = maxOf(at, LocalDate.parse(o.getString("day")).atTime(18, 0).atZone(zone).toInstant().toEpochMilli()) }
        // Nobody asked to be told of an episode at night. A game's start is told when it is: it was asked for.
        if (kind == Kind.EPISODE) {
            val t = Instant.ofEpochMilli(at).atZone(zone)
            if (t.hour < 8) at = t.toLocalDate().atTime(8, 0).atZone(zone).toInstant().toEpochMilli()
            if (t.hour >= 22) at = t.toLocalDate().plusDays(1).atTime(8, 0).atZone(zone).toInstant().toEpochMilli()
        }
        return Entry(o.optString("id"), kind, at, o.optLong("until"), o.optString("title"), o.optString("text"), o.optString("open"))
    }

    /** Reads the plan, tells what is due, and sets the alarm for what is next. */
    fun look(context: Context) {
        // Recording's separate plan goes by the same moments (a change, a restart, an update, the clock).
        runCatching { RecordService.arm(context) }.onFailure { Log.w(TAG, "recording plan", it) }
        val plan = runCatching { JSONObject(File(context.filesDir, "core/notices.json").readText()) }.getOrNull() ?: return
        val kept = kept(context)
        val profile = plan.optString("profile")
        if (kept.getString("profile", profile) != profile) clear(context)
        val list = plan.optJSONArray("entries")
        val all = (0 until (list?.length() ?: 0)).mapNotNull { list?.optJSONObject(it)?.let(::entry) }
        val now = System.currentTimeMillis()
        fun told(e: Entry): Boolean {
            val at = kept.getLong("told|$profile|${e.id}", 0)
            // A game put off after it was told is told again.
            return at != 0L && (e.kind != Kind.GAME || e.at < at + HOUR / 2)
        }
        val open = all.filter { it.until > now && !told(it) }
        val (due, next) = open.partition { it.at <= now }
        val marks = kept.edit().putString("profile", profile)
        for ((key, at) in kept.all) if (key.startsWith("told|") && at is Long && at < now - 96 * HOUR) marks.remove(key)
        if (allowed(context)) {
            val front = inFront()
            for (e in due.filter { it.kind != Kind.EPISODE }) if (!front) starts(context, e, now)
            episodes(context, due.filter { it.kind == Kind.EPISODE })
        }
        for (e in due) marks.putLong("told|$profile|${e.id}", maxOf(e.at, now))
        marks.apply()
        alarms(context, next)
        // Only games move. Asked for nowhere, nothing is woken for them.
        val teams = plan.optJSONArray("teams")?.length() ?: 0
        val games = plan.optJSONObject("wants")?.optBoolean("games") == true && (teams > 0 || all.any { it.kind == Kind.GAME })
        refreshes(context, games)
        woken(context, games || next.isNotEmpty())
    }

    /** Everything that was of a profile this phone is no longer on. */
    private fun clear(context: Context) {
        val mine = setOf(Kind.GAME.channel, Kind.PROGRAMME.channel, Kind.EPISODE.channel)
        for (n in manager(context).activeNotifications) if (n.notification.channelId in mine) manager(context).cancel(n.tag, n.id)
    }

    private fun starts(context: Context, e: Entry, now: Long) {
        val late = now - e.at > 10 * 60_000
        val text = if (late) Strings.noticeStartedAt(context, android.text.format.DateFormat.getTimeFormat(AppLanguage.localized(context)).format(Date(e.at))) else e.text
        val n = builder(context, e.kind, e.title, text, e.open).setWhen(e.at).setShowWhen(true).setCategory(Notification.CATEGORY_REMINDER)
            // Over by then, and nothing to be told.
            .setTimeoutAfter(e.until - now)
        manager(context).notify(e.id, 1, n.build())
    }

    /** One notification, however many: those of before that are still up are in it too. */
    private fun episodes(context: Context, due: List<Entry>) {
        if (due.isEmpty()) return
        val up = manager(context).activeNotifications.firstOrNull { it.tag == "episodes" }?.notification?.extras?.getStringArrayList("lines").orEmpty()
        val lines = ArrayList((due.map { "${it.title}\n${it.text}" } + up).distinct())
        val n = if (lines.size == 1) {
            builder(context, Kind.EPISODE, due[0].title, due[0].text, due[0].open)
        } else {
            val names = lines.map { it.substringBefore('\n') }.distinct()
            val style = Notification.InboxStyle()
            for (l in lines.take(6)) style.addLine(l.replace("\n", "  "))
            builder(context, Kind.EPISODE, Strings.noticeNewEpisodes(context, lines.size), names.joinToString(", "), "home").setStyle(style)
        }
        n.extras.putStringArrayList("lines", lines)
        manager(context).notify("episodes", 1, n.build())
    }

    /** Until then what became of an answer stays up, though the TV no longer waits. By [SystemClock.elapsedRealtime]; main thread. */
    private var answerUntil = 0L

    /** Someone at a TV picked this phone to type there, or (null) that is over. Gone by itself after ten minutes. */
    private fun typing(context: Context, o: JSONObject?) {
        if (o == null) {
            if (SystemClock.elapsedRealtime() >= answerUntil) manager(context).cancel("typing", 1)
            return
        }
        answerUntil = 0L
        if (!allowed(context)) return
        // The channel from when every phone was told of every box. How much a channel shows can't be changed, so this is another.
        manager(context).deleteNotificationChannel("typing")
        val tv = o.optString("name").ifEmpty { Strings.noticeYourTv(context) }
        val label = o.optString("label")
        val n = builder(context, Kind.TYPING, Strings.noticeTypeFor(context, tv), label, o.optString("open"))
        // What is typed in a notification can be read there, and stays in it: a password is typed in the app.
        if (!o.optBoolean("secure")) n.addAction(typingAction(context, o, label))
        manager(context).notify("typing", 1, n.setCategory(Notification.CATEGORY_MESSAGE).setOnlyAlertOnce(true).setTimeoutAfter(10 * 60_000).build())
    }

    private fun typingAction(context: Context, o: JSONObject, label: String): Notification.Action {
        // It names its receiver, which only this app can call. Android puts the answer into it, so from 31 on it has to be mutable.
        val to = Intent(context, TypingReceiver::class.java).setAction(TypingReceiver.TYPED)
            .putExtra("device", o.optString("device")).putExtra("field", o.optString("field"))
            .putExtra("name", o.optString("name")).putExtra("open", o.optString("open"))
        val mutable = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
        val sends = PendingIntent.getBroadcast(context, 0, to, mutable or PendingIntent.FLAG_UPDATE_CURRENT)
        return Notification.Action.Builder(Icon.createWithResource(context, android.R.drawable.ic_menu_edit), Strings.noticeType(context), sends)
            .addRemoteInput(RemoteInput.Builder(TypingReceiver.TEXT).setLabel(label.ifEmpty { Strings.noticeText(context) }).build())
            .setAllowGeneratedReplies(false).build()
    }

    /** An answer is on its way: what is said of it is the next thing to show. Main thread. */
    fun typingSends() { answerUntil = SystemClock.elapsedRealtime() + 30_000 }

    /** What became of it, shown for a moment. Any thread. */
    fun typingSent(context: Context, name: String, open: String, how: Int) {
        val tv = name.ifEmpty { Strings.noticeTheTv(context) }
        val words = when (how) {
            0 -> Strings.noticeSentTo(context, tv)
            1 -> Strings.noticeNoLongerWaits(context, tv)
            2 -> Strings.noticeCouldNotReach(context, tv)
            else -> Strings.noticeClosed(context)
        }
        val time = if (how == 0) 3_000L else 10_000L
        main.post {
            runCatching {
                answerUntil = SystemClock.elapsedRealtime() + time
                // The same notification again: until it is, Android shows the answer as being sent.
                val n = builder(context, Kind.TYPING, Strings.noticeTypeFor(context, tv), words, open).setOnlyAlertOnce(true).setTimeoutAfter(time)
                manager(context).notify("typing", 1, n.build())
            }.onFailure { Log.w(TAG, "typing", it) }
        }
    }

    /** A download that ended. The app shows it itself while it's in front. */
    private fun saved(context: Context, o: JSONObject) {
        if (!allowed(context) || inFront()) return
        val words = if (o.optBoolean("done")) Strings.downloadDownloaded(context) else Strings.downloadFailed(context)
        manager(context).notify("saved|${o.optString("id")}", 1, builder(context, Kind.DOWNLOAD, o.optString("title"), words, o.optString("open")).build())
    }

    fun builder(context: Context, kind: Kind, title: String, text: String, open: String): Notification.Builder {
        val ui = AppLanguage.localized(context)
        val channel = NotificationChannel(kind.channel, kind.title(ui), kind.importance).apply {
            if (kind.silent) { setSound(null, null); enableVibration(kind == Kind.TYPING); setShowBadge(false) }
        }
        manager(context).createNotificationChannel(channel)
        val small = ui.resources.getIdentifier("ic_launcher_monochrome", "drawable", context.packageName)
        // It names its activity, so the link needs no filter that a web page could use.
        val opens = Intent(Intent.ACTION_VIEW, Uri.parse("jasktv://open/$open"), context, JaskActivity::class.java)
        return Notification.Builder(ui, kind.channel)
            .setSmallIcon(if (small != 0) small else android.R.drawable.ic_media_play)
            .setContentTitle(title).setContentText(text).setAutoCancel(true)
            .setContentIntent(PendingIntent.getActivity(context, 0, opens, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
    }

    // ---- when it's looked at again -------------------------------------------------------------------------------------------

    /**
     * Two at most: the next start, to the minute, and the next episode, whenever the phone is awake in the half hour after. A start
     * told an hour late is no use, and only an exact alarm is kept to while the phone sleeps.
     */
    private fun alarms(context: Context, next: List<Entry>) {
        val alarms = context.getSystemService(Context.ALARM_SERVICE) as AlarmManager
        fun ring(code: Int) = PendingIntent.getBroadcast(context, code, Intent(context, NoticeReceiver::class.java).setAction(ALARM), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val start = next.filter { it.kind != Kind.EPISODE }.minOfOrNull { it.at }
        if (start == null) alarms.cancel(ring(1))
        else if (Build.VERSION.SDK_INT < 31 || alarms.canScheduleExactAlarms()) alarms.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, start, ring(1))
        else alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, start, ring(1))
        val episode = next.filter { it.kind == Kind.EPISODE }.minOfOrNull { it.at }
        if (episode == null) alarms.cancel(ring(2)) else alarms.setWindow(AlarmManager.RTC, episode, HOUR / 2, ring(2))
    }

    private fun refreshes(context: Context, on: Boolean) {
        val jobs = context.getSystemService(Context.JOB_SCHEDULER_SERVICE) as JobScheduler
        if (!on) return jobs.cancel(JOB)
        if (jobs.getPendingJob(JOB) != null) return
        jobs.schedule(
            JobInfo.Builder(JOB, ComponentName(context, NoticeJob::class.java)).setPeriodic(6 * HOUR, 2 * HOUR)
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY).setRequiresBatteryNotLow(true).setPersisted(true).build(),
        )
    }

    /** Whether Android wakes [NoticeReceiver] after a restart. It's off in the manifest: a TV never has it on. */
    private fun woken(context: Context, on: Boolean) {
        val state = if (on) PackageManager.COMPONENT_ENABLED_STATE_ENABLED else PackageManager.COMPONENT_ENABLED_STATE_DEFAULT
        val me = ComponentName(context, NoticeReceiver::class.java)
        if (context.packageManager.getComponentEnabledSetting(me) != state) context.packageManager.setComponentEnabledSetting(me, state, PackageManager.DONT_KILL_APP)
    }

    /** The job's work, on a thread of its own. */
    fun refresh(context: Context) {
        // What JNI_OnLoad is spared when it's only for this (android.rs).
        runCatching { Os.setenv("JASKTV_JOB", "1", false) }
        System.loadLibrary("jasktv_rune")
        noticesRefresh(File(context.filesDir, "core").path)
        main.post { runCatching { look(context) }.onFailure { Log.w(TAG, "after a refresh", it) } }
    }
}

/** The alarm, and what unsets one: a restart, an update of the app, a clock or time zone that changed. */
class NoticeReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (Notices.isTv(context)) return
        runCatching { Notices.look(context.applicationContext) }.onFailure { Log.w(Notices.TAG, "${intent.action}", it) }
    }
}

/**
 * What was typed in a notification for a TV: sent from here, without the app. What was typed is never logged.
 * The app's process may have ended since the notification came; then there is nothing to send it with, and it says so.
 */
class TypingReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != TYPED) return
        val text = RemoteInput.getResultsFromIntent(intent)?.getCharSequence(TEXT)?.toString() ?: return
        val app = context.applicationContext
        val (name, open) = intent.getStringExtra("name").orEmpty() to intent.getStringExtra("open").orEmpty()
        val (device, field) = intent.getStringExtra("device").orEmpty() to intent.getStringExtra("field").orEmpty()
        Notices.typingSends()
        val pending = goAsync()
        Thread({
            try {
                // With no app there is no library either, which is an error rather than an exception: runCatching takes both.
                val how = runCatching { typingReply(device, field, text.toByteArray(Charsets.UTF_8)) }.getOrDefault(3)
                Notices.typingSent(app, name, open, how)
            } finally {
                pending.finish()
            }
        }, "jasktv-typing").start()
    }

    companion object {
        const val TYPED = "app.jasktv.rune.TYPED"
        const val TEXT = "text"
    }
}

/** Reads the times of games again, four times a day. It asks the sports sources only, never the playlist's provider. */
class NoticeJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        if (Notices.isTv(this)) return false
        Thread({
            runCatching { Notices.refresh(applicationContext) }.onFailure { Log.w(Notices.TAG, "the schedules weren't read", it) }
            jobFinished(params, false)
        }, "jasktv-notices").start()
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean = false
}
