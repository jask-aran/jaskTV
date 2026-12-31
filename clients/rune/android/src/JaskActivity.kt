package app.jasktv.rune

import android.Manifest
import android.app.PictureInPictureParams
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.database.ContentObserver
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.storage.StorageManager
import android.util.DisplayMetrics
import android.util.Log
import android.util.Rational
import android.media.AudioAttributes
import android.media.SoundPool
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.provider.Settings
import android.view.Display
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowManager
import android.widget.FrameLayout
import dev.rune.RuneActivity
import java.lang.ref.WeakReference
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReferenceArray
import kotlin.math.abs
import kotlin.math.round

/** The lines of the display mode in use, for the "Match display" source setting (android.rs). */
private external fun nativeDisplayLines(lines: Int)

/** What this device is and whether it is on power and on mobile data (android.rs). */
private external fun nativeDeviceState(tv: Boolean, power: Boolean, metered: Boolean)

/** Where downloads can be kept (android.rs): a line each, its name and its folder with a tab between. */
private external fun nativeStorages(all: String)

/** This device's own storage, and a card or drive in it: an app may write in its own folder there without asking. */
private fun tellStorages(context: Context) {
    val app = context.applicationContext
    // The folders are made as they are asked for.
    kotlin.concurrent.thread {
        runCatching {
            val volumes = app.getSystemService(Context.STORAGE_SERVICE) as StorageManager
            val words = AppLanguage.localized(app)
            val cards = app.getExternalFilesDirs(null).filterNotNull()
                .filter { runCatching { Environment.isExternalStorageRemovable(it) && Environment.getExternalStorageState(it) == Environment.MEDIA_MOUNTED }.getOrDefault(false) }
                .map { (volumes.getStorageVolume(it)?.getDescription(words) ?: Strings.storageSdCard(words)) to it.absolutePath }
            nativeStorages((listOf(Strings.storageInternal(words) to "") + cards).joinToString("\n") { (name, path) -> "${name.replace('\t', ' ').replace('\n', ' ')}\t$path" })
        }.onFailure { Log.w("jaskTV", "the storages can't be read", it) }
    }
}

/**
 * Tells the native side, at the start and whenever it changes, what decides if this device does background work for the
 * account's other devices when there is no home server: never a phone on its battery or on mobile data.
 */
private object DeviceState {
    private var started = false
    private var tv = false
    @Volatile private var power = false
    @Volatile private var metered = true

    fun start(context: Context, isTv: Boolean) {
        if (started) return
        started = true
        tv = isTv
        val app = context.applicationContext
        runCatching {
            // Sticky: registering without a receiver only reads the last one.
            val now = app.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
            power = (now?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0
            val changes = IntentFilter(Intent.ACTION_POWER_CONNECTED).apply { addAction(Intent.ACTION_POWER_DISCONNECTED) }
            app.registerReceiver(object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    power = intent.action == Intent.ACTION_POWER_CONNECTED
                    tell()
                }
            }, changes)
        }
        runCatching {
            val network = app.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
            network.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(net: Network, can: NetworkCapabilities) {
                    val now = !can.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                    if (now != metered) { metered = now; tell() }
                }
                override fun onLost(net: Network) { metered = true; tell() }
            })
        }
        tell()
    }

    private fun tell() { runCatching { nativeDeviceState(tv, power, metered) } }
}

/**
 * Rune's host activity with what the old app did around the player: a phone browses upright and turns on its side
 * to play, a tablet turns freely and a TV is left alone; a phone or tablet leaving the player goes to picture in
 * picture; a TV can switch its refresh rate to suit the video. The native side calls [setPlaying] and
 * [matchFrameRate].
 */
class JaskActivity : RuneActivity() {
    private var soundPool: SoundPool? = null
    private var navSound = 0
    private var selectSound = 0

    // Android player (ExoHost.kt): the wrapper frame installed in onCreate (bottom children
    // reserved for one host per multiview slot, created on first use; slot 0 is prewarmed).
    // Main thread only; the statics below read the array from Rust threads.
    private var exoFrame: FrameLayout? = null
    private val exoHosts = AtomicReferenceArray<ExoHost?>(EXO_SLOTS)
    // Per-slot generation fences live here so a close before the slot's first host is remembered.
    private val exoFences = Array(EXO_SLOTS) { PaneFence() }
    // Fractional pane bounds per slot; an unset slot fills the frame as single playback always did.
    private val exoBounds = Array(EXO_SLOTS) { PaneBounds() }
    // Each slot's PlayerMemory caps, kept before its host exists and changed as panes open, close and settle.
    private val exoMemory = arrayOfNulls<ExoMemoryLimits>(EXO_SLOTS)
    // Slot whose video surface is raised on the media layer for full screen; -1 for none.
    private var raisedSlot = -1
    // Standing state: the app is out of sight, or in the little window, whatever is open. Multiview holds on these;
    // one pane keeps the single-player policy (Sound only goes on).
    private var away = false
    private var inPicture = false
    // True once Multiview was seen while out of sight; kept until the app is back in sight.
    private var heldMulti = false
    // Slots asked to open since their last close (counted from exoOpen, before the first frame); main thread only.
    private val exoAsked = BooleanArray(EXO_SLOTS)

    /**
     * The Exo host for [slot], created on the main thread under RuneView (just below it, so
     * RuneView stays on top and keeps focus/touches). RuneView is translucent app-wide on
     * Android (`App::transparent`, lib.rs) and z-ordered on top, so the SurfaceView shows
     * through wherever the player root paints nothing; the host's [onOverlay] hook is a no-op
     * retained for symmetry with show/hide. Returns null (caught) if construction fails; an Exo
     * open then publishes an error snapshot instead of crashing startup.
     */
    private fun exoHostOrNull(slot: Int): ExoHost? {
        if (slot !in 0 until EXO_SLOTS) return null
        exoHosts.get(slot)?.let { return it }
        val frame = exoFrame ?: return null
        return runCatching {
            ExoHost(this, { _ -> }, exoFences[slot]).also { host ->
                exoMemory[slot]?.let { host.setMemoryLimits(it) }
                val at = frame.indexOfChild(runeView).coerceAtLeast(0)
                frame.addView(
                    host, at,
                    FrameLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.MATCH_PARENT,
                    ),
                )
                // Publish only once attached: a failed addView must not leave a live-looking host.
                exoHosts.set(slot, host)
                applyBounds(slot)
            }
        }.getOrNull()
    }

    private fun askedPanes(): Int = (0 until EXO_SLOTS).count { exoAsked[it] || exoHosts.get(it)?.hasItem() == true }

    private fun soleActiveHost(): ExoHost? {
        val active = BooleanArray(EXO_SLOTS) { exoHosts.get(it)?.hasItem() == true }
        val slot = soleActiveSlot(active)
        return if (slot >= 0) exoHosts.get(slot) else null
    }

    /** Stores fractional pane bounds for [slot] and applies them in pixels to the host, if made. */
    private fun setBounds(slot: Int, x: Float, y: Float, w: Float, h: Float) {
        if (slot !in 0 until EXO_SLOTS) return
        exoBounds[slot].set(x, y, w, h)
        applyBounds(slot)
    }

    private fun applyBounds(slot: Int) {
        val frame = exoFrame ?: return
        val host = exoHosts.get(slot) ?: return
        val b = exoBounds[slot].fractions()
        if (b == null) {
            val lp = host.layoutParams
            if (lp?.width != ViewGroup.LayoutParams.MATCH_PARENT || lp?.height != ViewGroup.LayoutParams.MATCH_PARENT) {
                host.layoutParams = FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                )
            }
            if (raisedSlot == slot) lowerSurface(slot)
            hideOthersForFull(frame)
            return
        }
        val fw = frame.width
        val fh = frame.height
        if (fw <= 0 || fh <= 0) return
        val left = round(b[0] * fw).toInt().coerceIn(0, fw)
        val top = round(b[1] * fh).toInt().coerceIn(0, fh)
        val right = round((b[0] + b[2]) * fw).toInt().coerceIn(left, fw)
        val bottom = round((b[1] + b[3]) * fh).toInt().coerceIn(top, fh)
        val lp = host.layoutParams as? FrameLayout.LayoutParams
            ?: FrameLayout.LayoutParams(right - left, bottom - top)
        lp.width = right - left
        lp.height = bottom - top
        lp.leftMargin = left
        lp.topMargin = top
        lp.gravity = Gravity.TOP or Gravity.START
        host.layoutParams = lp
        // Raise the actual SurfaceView sublayer for a full-frame pane, not just the view order:
        // Android stacks equal media layers by creation order. RuneView stays on top in its panel layer.
        if (exoBounds[slot].full) raiseSurface(slot) else if (raisedSlot == slot) lowerSurface(slot)
        hideOthersForFull(frame)
    }

    // The raised pane's picture is aspect-fitted, so its bars would show the other panes' surfaces; while one pane is
    // full the others stay attached and playing but are moved out of the frame, and slide back without a new surface.
    private fun hideOthersForFull(frame: FrameLayout) {
        for (i in 0 until EXO_SLOTS) exoHosts.get(i)?.translationX = hiddenOffsetX(raisedSlot, i, frame.width)
    }

    private fun applyAllBounds() {
        for (slot in 0 until EXO_SLOTS) if (exoHosts.get(slot) != null) applyBounds(slot)
    }

    private fun raiseSurface(slot: Int) {
        if (raisedSlot == slot) return
        raisedSlot = slot
        val flags = surfaceOverlayFlags(EXO_SLOTS, slot)
        for (i in 0 until EXO_SLOTS) exoHosts.get(i)?.setSurfaceOverlay(flags[i])
    }

    private fun lowerSurface(slot: Int) {
        if (raisedSlot != slot) return
        raisedSlot = -1
        val flags = surfaceOverlayFlags(EXO_SLOTS, -1)
        for (i in 0 until EXO_SLOTS) exoHosts.get(i)?.setSurfaceOverlay(flags[i])
    }

    /** Forgets the slot's bounds (the app says so: Multiview ended, or a plain single open) so the host fills the frame again. */
    private fun resetBounds(slot: Int) {
        exoBounds[slot].reset()
        applyBounds(slot)
        exoFrame?.let { hideOthersForFull(it) }
    }

    /** Works the hold out again from the standing state; called at every change of sight and at every open. */
    private fun syncHold() {
        val sight = away || inPicture
        if (!sight) heldMulti = false
        else if (holdsPanes(true, askedPanes(), heldMulti)) heldMulti = true
        for (slot in 0 until EXO_SLOTS) exoHosts.get(slot)?.setHeld(heldMulti)
    }

    /**
     * Makes the Exo host once the first page is up, so the first film doesn't wait for it; one opened sooner makes it
     * itself ([exoOpen]). Not in onCreate: nothing is drawn before that ends, and checking the few hundred classes of
     * Media3 and OkHttp took over a second of it on a Fire TV. They are read on a thread of their own, and what is made
     * here is thrown away: the classes stay.
     */
    @androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
    private fun readyPlayer() {
        if (exoHosts.get(0) != null || isDestroyed) return
        val app = applicationContext
        Thread({
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_BACKGROUND)
            runCatching {
                okhttp3.OkHttpClient.Builder().build()
                androidx.media3.exoplayer.trackselection.DefaultTrackSelector(app).buildUponParameters().build()
                Class.forName("androidx.media3.ui.SubtitleView")
                Class.forName("app.jasktv.rune.ExoHost")
            }
            main.post { if (!isDestroyed) exoHostOrNull(0) }
        }, "player-ready").start()
    }

    // Settings.System.SOUND_EFFECTS_ENABLED, read once at create and refreshed by the observer below, so a
    // focus tick never queries the ContentResolver. Only touched on the main thread (the observer is
    // registered on the main Handler and playSound is posted there); @Volatile keeps that obvious.
    @Volatile private var soundEffectsEnabled = true
    private var soundEffectsObserver: ContentObserver? = null

    private fun readSoundEffectsEnabled(): Boolean =
        runCatching { Settings.System.getInt(contentResolver, Settings.System.SOUND_EFFECTS_ENABLED, 1) != 0 }.getOrDefault(true)

    private fun watchSoundEffects() {
        soundEffectsEnabled = readSoundEffectsEnabled()
        val observer = object : ContentObserver(main) {
            override fun onChange(selfChange: Boolean) {
                soundEffectsEnabled = readSoundEffectsEnabled()
            }
        }
        soundEffectsObserver = observer
        runCatching {
            contentResolver.registerContentObserver(
                Settings.System.getUriFor(Settings.System.SOUND_EFFECTS_ENABLED), false, observer
            )
        }
    }

    /** Soft D-pad tick / select pop from res/raw (the old Compose app's own jask_nav/jask_select). */
    private fun initSounds() {
        if (soundPool != null) return
        runCatching {
            val nav = resources.getIdentifier("jask_nav", "raw", packageName)
            val sel = resources.getIdentifier("jask_select", "raw", packageName)
            if (nav == 0 || sel == 0) return
            val pool = SoundPool.Builder().setMaxStreams(3).setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build()
            ).build()
            navSound = pool.load(this, nav, 1)
            selectSound = pool.load(this, sel, 1)
            soundPool = pool
        }
    }

    /** Main thread only (see [playNavSound]): the lazy [initSounds] and the pool play both run here. */
    private fun playSound(kind: Int) {
        runCatching {
            if (soundPool == null) initSounds()
            if (!soundEffectsEnabled) return
            val id = if (kind == 1) selectSound else navSound
            if (id != 0) soundPool?.play(id, 1f, 1f, 1, 0, 1f)
        }
    }

    // Low-volume startup/lifecycle evidence for Fire TV diagnostics (logcat tag `RuneDiag`): a few
    // lines per event, no secrets, no behaviour change. Every read is defensive (runCatching via
    // diagLine/diagDisplay) so a diagnostic can never break startup. The configuration line is read
    // after super.* so onConfigurationChanged reports the new values.
    private fun diagConfig(): String {
        val c = resources.configuration
        val m = resources.displayMetrics
        val orientation = when (c.orientation) {
            Configuration.ORIENTATION_LANDSCAPE -> "landscape"
            Configuration.ORIENTATION_PORTRAIT -> "portrait"
            else -> "undefined/${c.orientation}"
        }
        return "config=$orientation ${c.screenWidthDp}x${c.screenHeightDp}dp smallest=${c.smallestScreenWidthDp}dp " +
            "densityDpi=${c.densityDpi} fontScale=${c.fontScale} uiModeType=${c.uiMode and Configuration.UI_MODE_TYPE_MASK} " +
            "metrics=${m.widthPixels}x${m.heightPixels} density=${m.density} scaledDensity=${m.scaledDensity}"
    }

    @Suppress("DEPRECATION")
    private fun diagDisplay(): String = runCatching {
        val d = display() ?: return@runCatching "display=null"
        val mode = d.mode
        val real = DisplayMetrics().also { d.getRealMetrics(it) }
        "display=${mode?.physicalWidth}x${mode?.physicalHeight} refresh=${mode?.refreshRate ?: d.refreshRate} " +
            "real=${real.widthPixels}x${real.heightPixels} realDensityDpi=${real.densityDpi} xdpi=${real.xdpi} ydpi=${real.ydpi}"
    }.getOrDefault("display=unavailable")

    private fun diagLine(event: String) {
        runCatching { Log.i("RuneDiag", "$event ${diagConfig()} ${diagDisplay()}") }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        // Rune starts core inside super.onCreate. Give it the same name and kind as the Kotlin client.
        val kind = when {
            isTv() || packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK) ||
                packageManager.hasSystemFeature(PackageManager.FEATURE_TELEVISION) -> "tv"
            resources.configuration.smallestScreenWidthDp >= 600 -> "tablet"
            else -> "phone"
        }
        val name = runCatching { Settings.Global.getString(contentResolver, "device_name") }.getOrNull()
            ?.trim()?.takeIf { it.isNotEmpty() } ?: when {
                Build.MODEL == "AFTKRT" -> "Fire TV Stick 4K Max"
                Build.MODEL.startsWith(Build.MANUFACTURER, ignoreCase = true) -> Build.MODEL
                else -> "${Build.MANUFACTURER.replaceFirstChar { it.uppercase() }} ${Build.MODEL}"
            }
        // The id Android gives this app on this device: installing it again keeps it, so signing in again is the same device.
        val install = android.provider.Settings.Secure.getString(contentResolver, android.provider.Settings.Secure.ANDROID_ID).orEmpty()
        clientIdentity = "$kind\n${name.replace('\n', ' ')}\n$install"
        app = applicationContext
        super.onCreate(savedInstanceState)
        current = WeakReference(this)
        display()?.mode?.let { m -> runCatching { nativeDisplayLines(minOf(m.physicalWidth, m.physicalHeight)) } }
        DeviceState.start(this, isTv())
        tellStorages(this)
        // RuneActivity set RuneView (or a splash wrapper) as the content view. Re-parent
        // RuneView into our own frame and add the Exo host at index 0 underneath it. RuneView's
        // surface lifecycle is built for detach/reattach across recreation, and focus is
        // re-requested after the move. A splash wrapper, if one were configured (none is in
        // our manifest), would be orphaned by this swap.
        runCatching {
            val frame = FrameLayout(this)
            // Black behind everything: RuneView is always translucent on Android, so pixels
            // Rune does not paint (letterbox bars, pre-first-frame) composite over this frame
            // and the window instead of the default grey window background. Browsing pages
            // paint their own opaque fills, so black only ever shows around video.
            frame.setBackgroundColor(android.graphics.Color.BLACK)
            window.setBackgroundDrawable(android.graphics.drawable.ColorDrawable(android.graphics.Color.BLACK))
            window.decorView.setBackgroundColor(android.graphics.Color.BLACK)
            (runeView.parent as? ViewGroup)?.removeView(runeView)
            exoFrame = frame
            frame.addView(
                runeView,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                ),
            )
            // RuneView is translucent at the app level (App::transparent on Android); keep it
            // above the lazily added Exo SurfaceView so controls remain visible and focused.
            runeView.setZOrderOnTop(true)
            // Rune's own, as something is picked up, would come beside the app's and not know its setting.
            runeView.isHapticFeedbackEnabled = false
            setContentView(frame)
            frame.addOnLayoutChangeListener { _, l, t, r, b, oldL, oldT, oldR, oldB ->
                if (r - l != oldR - oldL || b - t != oldB - oldT) applyAllBounds()
            }
            runeView.requestFocus()
        }
        main.postDelayed({ readyPlayer() }, 3_000)
        watchSoundEffects()
        initSounds()
        applyPlaying()
        runCatching {
            val version = runCatching { packageManager.getPackageInfo(packageName, 0).versionName ?: "?" }.getOrDefault("?")
            Log.i(
                "RuneDiag",
                "onCreate pid=${android.os.Process.myPid()} version=$version recreated=${savedInstanceState != null} " +
                    "manufacturer=${Build.MANUFACTURER} model=${Build.MODEL} device=${Build.DEVICE} product=${Build.PRODUCT} " +
                    "release=${Build.VERSION.RELEASE} sdk=${Build.VERSION.SDK_INT} abis=${Build.SUPPORTED_ABIS.joinToString(",")} " +
                    "${diagConfig()} ${diagDisplay()}"
            )
        }
    }

    override fun onStart() {
        super.onStart()
        started = true
        // Back in sight: release the hold, restoring each pane's own play/pause intent.
        away = false
        syncHold()
        TvVoice.here()
        PlayerService.back(this)
        diagLine("onStart")
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        leftPicture = false
        diagLine("onResume inPip=$isInPictureInPictureMode inMultiWindow=$isInMultiWindowMode playing=$playing")
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        diagLine("onConfigurationChanged")
        // The hosts stay attached across rotation; rebuild pixel bounds from the stored fractions.
        exoFrame?.post { applyAllBounds() }
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        diagLine("onTrimMemory level=$level")
    }

    override fun onLowMemory() {
        super.onLowMemory()
        diagLine("onLowMemory")
    }

    override fun onDestroy() {
        diagLine("onDestroy changingConfigurations=$isChangingConfigurations")
        if (current.get() === this) current = WeakReference<JaskActivity>(null)
        for (slot in 0 until EXO_SLOTS) {
            exoHosts.get(slot)?.release()
            exoHosts.set(slot, null)
            exoBounds[slot].reset()
            exoMemory[slot] = null
            exoAsked[slot] = false
            exoFences[slot] = PaneFence()
        }
        exoErrors = List(EXO_SLOTS) { "" }
        raisedSlot = -1
        away = false
        inPicture = false
        heldMulti = false
        exoFrame = null
        soundEffectsObserver?.let { runCatching { contentResolver.unregisterContentObserver(it) } }
        soundEffectsObserver = null
        soundPool?.release()
        soundPool = null
        navSound = 0
        selectSound = 0
        super.onDestroy()
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        TvVoice.key(event)
        return super.dispatchKeyEvent(event)
    }

    /**
     * Physical TV-remote keys Rune's Android key table drops (its nativeKeyDown returns false for
     * them, so they land here): Channel Up/Down and Info/Guide. Re-dispatch them to the Rune view
     * under keycodes Rune does map, which lib.rs binds: PageUp/PageDown zap while a live channel
     * plays and scroll browsing pages otherwise; plain F8/F9 are otherwise unused by the app and
     * carry Info (stream stats) and Guide (Live guide) — see REMOTE_INFO_FUNCTION /
     * REMOTE_GUIDE_FUNCTION in lib.rs. D-pad/OK/Menu and the media transport keys are mapped by
     * Rune itself; Back goes through RuneActivity's Back handling (Escape); volume, Home and
     * Alexa stay with the system and are never intercepted.
     */
    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean =
        remapRemoteKey(event) || super.onKeyDown(keyCode, event)

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean =
        remapRemoteKey(event) || super.onKeyUp(keyCode, event)

    private fun remapRemoteKey(event: KeyEvent): Boolean {
        val mapped = when (event.keyCode) {
            KeyEvent.KEYCODE_CHANNEL_UP -> KeyEvent.KEYCODE_PAGE_UP
            KeyEvent.KEYCODE_CHANNEL_DOWN -> KeyEvent.KEYCODE_PAGE_DOWN
            KeyEvent.KEYCODE_INFO -> KeyEvent.KEYCODE_F8
            KeyEvent.KEYCODE_GUIDE -> KeyEvent.KEYCODE_F9
            else -> return false
        }
        val synthetic = KeyEvent(
            event.downTime, event.eventTime, event.action, mapped, event.repeatCount,
            event.metaState, event.deviceId, event.scanCode, event.flags, event.source
        )
        runeView.dispatchKeyEvent(synthetic)
        return true
    }

    private fun isTv(): Boolean =
        (resources.configuration.uiMode and Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_TELEVISION

    private fun pipSupported(): Boolean =
        !isTv() && packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    private fun pipParams(): PictureInPictureParams {
        val b = PictureInPictureParams.Builder().setAspectRatio(Rational(16, 9))
        PlayerService.shape(this, b)
        if (Build.VERSION.SDK_INT >= 31) b.setAutoEnterEnabled(playing && PlayerService.shrinks()).setSeamlessResizeEnabled(true)
        return b.build()
    }

    /** The little window's shape and buttons, and whether leaving the app opens it. */
    fun applyPicture() {
        if (pipSupported()) runCatching { setPictureInPictureParams(pipParams()) }
    }

    private fun applyAwake() {
        if (awake) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }

    private fun applyPlaying() {
        applyAwake()
        applyPicture()
        // While the player is up the picture owns the screen: hide the status and navigation bars
        // (immersive, swipe to peek) and bring them back for browsing. In PiP the window is separate.
        applySystemBars(hidden = playing && !isInPictureInPictureMode)
        if (!playing) preferMode(0)
        if (isTv() || isInMultiWindowMode) return
        requestedOrientation = when {
            playing -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            resources.configuration.smallestScreenWidthDp >= 600 -> ActivityInfo.SCREEN_ORIENTATION_FULL_USER
            else -> ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT
        }
    }

    @Suppress("DEPRECATION")
    private fun applySystemBars(hidden: Boolean) {
        // Android 10+ draws a contrast scrim behind the gesture bar even at transparent bar colours,
        // which reads as a solid black strip. Turn it off and keep both bars clear, so the app's own
        // top gradient (and its bottom fade) runs edge to edge behind them.
        if (Build.VERSION.SDK_INT >= 29) Api29Bars.clearContrast(window)
        if (Build.VERSION.SDK_INT >= 30) {
            if (hidden) Api30Bars.hide(window) else Api30Bars.show(window)
        } else if (hidden) {
            window.decorView.systemUiVisibility = (
                View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                    or View.SYSTEM_UI_FLAG_FULLSCREEN
                    or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                )
        } else {
            window.decorView.systemUiVisibility = (
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                )
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        diagLine("onWindowFocusChanged hasFocus=$hasFocus")
        // A system dialog or the notification shade can pass over the player and leave the bars
        // showing when focus returns; put the immersive hide straight back on.
        if (hasFocus && playing && !isInPictureInPictureMode) applySystemBars(hidden = true)
    }

    /** Isolated API 29+ helper so ART on API 26-28 never verifies the contrast-enforced setters. */
    private object Api29Bars {
        fun clearContrast(window: Window) {
            // PhoneWindow's insets controller dereferences the decor view without creating it (see
            // Api30Bars): create it first on the OEM builds that trip over that.
            window.decorView
            window.isNavigationBarContrastEnforced = false
            window.statusBarColor = android.graphics.Color.TRANSPARENT
            window.navigationBarColor = android.graphics.Color.TRANSPARENT
        }
    }

    /** Isolated API 30+ helper so ART on API 26-29 never verifies `WindowInsetsController`. */
    private object Api30Bars {
        fun hide(window: Window) {
            // PhoneWindow.getInsetsController() dereferences the decor view without creating it
            // (NPE on some OEM builds before setContentView): create it first, as RuneView does.
            window.decorView
            val controller = window.insetsController ?: return
            controller.systemBarsBehavior = android.view.WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            controller.hide(
                android.view.WindowInsets.Type.statusBars() or
                    android.view.WindowInsets.Type.navigationBars()
            )
        }

        fun show(window: Window) {
            window.decorView
            val controller = window.insetsController ?: return
            controller.show(
                android.view.WindowInsets.Type.statusBars() or
                    android.view.WindowInsets.Type.navigationBars()
            )
        }
    }

    // Android 12 and later enter picture in picture by themselves (setAutoEnterEnabled); older ones do it here.
    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (playing && PlayerService.shrinks() && Build.VERSION.SDK_INT < 31 && pipSupported()) runCatching { enterPictureInPictureMode(pipParams()) }
    }

    // Rune stops drawing when the activity pauses, but a picture-in-picture window is still on screen.
    // The Exo SurfaceView (when an item is open) rides the same window into PiP and keeps
    // presenting underneath the translucent RuneView. Closing the window stops the activity and then
    // says it is out of PiP (some versions the other way round); opening it out never stops it.
    private var started = false
    private var leftPicture = false
    @Volatile private var resumed = false

    override fun onPictureInPictureModeChanged(isInPictureInPictureMode: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        if (isInPictureInPictureMode) {
            // Several panes don't play on in the little window; hold them all and keep the hosts
            // and session for the return. One pane keeps playing as before.
            inPicture = true
            syncHold()
            runeView.onResume()
        } else {
            applySystemBars(hidden = playing)
            inPicture = false
            syncHold()
            if (started) leftPicture = true else PlayerService.gone(isTv(), closed = true)
        }
    }

    override fun onPause() {
        // Before Rune tells the app, which asks.
        resumed = false
        super.onPause()
        diagLine("onPause")
        if (isInPictureInPictureMode) runeView.onResume()
    }

    override fun onStop() {
        diagLine("onStop changingConfigurations=$isChangingConfigurations")
        started = false
        TvVoice.gone()
        if (!isChangingConfigurations) {
            // Multiview is held on going out of sight even under Sound only, where outside.rs keeps
            // the service and skips pause_now. Single playback keeps its existing policy.
            away = true
            syncHold()
            PlayerService.gone(isTv(), closed = leftPicture)
        }
        leftPicture = false
        super.onStop()
    }

    /** The cast's notification needs a yes since Android 13. Without one the cast goes on as well, only with no buttons outside the app. */
    private fun askToNotify() {
        if (askedToNotify || Build.VERSION.SDK_INT < 33 || isTv() || isFinishing) return
        askedToNotify = true
        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            runCatching { requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), NOTIFY_REQUEST) }
        }
    }

    /** The QR scanner's camera answer, logged so a denial is diagnosable from logcat (`jasktv-camera`). */
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == CAMERA_REQUEST) {
            val granted = grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED
            Log.i("jasktv-camera", "CAMERA permission ${if (granted) "granted" else "denied"}")
        }
    }

    @Suppress("DEPRECATION")
    private fun display(): Display? =
        if (Build.VERSION.SDK_INT >= 30) runCatching { display }.getOrNull() else windowManager.defaultDisplay

    private fun preferMode(id: Int) {
        val lp = window.attributes
        if (lp.preferredDisplayModeId == id) return
        lp.preferredDisplayModeId = id
        window.attributes = lp
    }

    /** Same resolution, a refresh rate that is a whole multiple of [fps], the highest such; null if none or already. */
    private fun pickMode(fps: Float): Int? {
        val d = display() ?: return null
        val now = d.mode
        fun multiple(refresh: Float): Boolean {
            val k = round(refresh / fps)
            return k >= 1 && abs(refresh - k * fps) / refresh < 0.001f
        }
        if (multiple(now.refreshRate)) return null
        return d.supportedModes
            .filter { it.physicalWidth == now.physicalWidth && it.physicalHeight == now.physicalHeight && multiple(it.refreshRate) }
            .maxByOrNull { it.refreshRate }?.modeId
    }

    companion object {
        @Volatile private var clientIdentity = ""
        @JvmStatic fun deviceIdentity(): String = clientIdentity

        @Volatile private var current = WeakReference<JaskActivity>(null)
        @Volatile private var playing = false
        @Volatile private var awake = false
        private val main = Handler(Looper.getMainLooper())

        /**
         * What a finger is told (src/haptics.rs, android.rs `haptic`). It comes from inside a touch, on the main thread, so it's
         * felt at once and waits for no frame.
         */
        @JvmStatic
        fun haptic(word: Int, light: Boolean) {
            if (Looper.myLooper() == Looper.getMainLooper()) feel(word, light) else main.post { feel(word, light) }
        }

        private fun feel(word: Int, light: Boolean) {
            val a = current.get() ?: return
            if (!a.isTv()) runCatching { Haptics.say(a.window.decorView, word, light) }
        }

        /**
         * Called from the Rune UI thread when TV navigation moves focus or selects a control. Posted to
         * [main] so SoundPool construction and playback always run on the main thread, never on the
         * caller's thread; the signature stays the static `(I)V` the native side resolves.
         */
        @JvmStatic
        fun playNavSound(kind: Int) {
            main.post { current.get()?.playSound(kind) }
        }

        @JvmStatic
        fun setPlaying(on: Boolean) {
            playing = on
            main.post { current.get()?.applyPlaying() }
        }

        /** Something plays, or is about to (android.rs `keep_awake`); any thread. */
        @JvmStatic
        fun keepAwake(on: Boolean) {
            awake = on
            main.post { current.get()?.applyAwake() }
        }

        /** A film goes from this device to a TV (android.rs `feeding`); any thread. */
        @JvmStatic
        fun casting(title: String, tv: String, playing: Boolean) {
            main.post {
                val a = current.get()
                a?.askToNotify()
                CastService.casting(a?.applicationContext, title, tv, playing)
                PlayerService.show(a, shown = false)
            }
        }

        @JvmStatic
        fun castEnded() { main.post { CastService.ended { PlayerService.show(current.get(), shown = false) } } }

        /** What plays, for the phone's media controls or a TV's Alexa (outside.rs `sync`, android.rs `now_playing`); any thread. */
        @JvmStatic
        fun nowPlaying(text: String) { main.post { val a = current.get(); if (a != null && Notices.isTv(a)) TvVoice.nowPlaying(a, text) else PlayerService.nowPlaying(a, text) } }

        @JvmStatic
        fun nowPicture(bytes: ByteArray) { PlayerService.nowPicture(current.get(), bytes) }

        /** The app's effective language tag (i18n::install), for Android's notifications, shortcuts and track choice; any thread. */
        @JvmStatic
        fun set_language(tag: String) {
            val context = current.get()?.applicationContext ?: app ?: return
            AppLanguage.install(context, tag)
        }

        /** Something for a phone's notifications (Notices.kt), from android.rs `notice`; any thread. */
        @JvmStatic
        fun notice(what: String, text: String) {
            val a = current.get()
            a?.applicationContext?.let { app = it }
            if (what == "update") return Updates.install(a ?: app ?: return, text)
            Notices.hear(app, a, what, text)
        }

        @JvmStatic
        fun mayNotify(): Boolean = (current.get() ?: app)?.let(Notices::allowed) ?: false

        /** Whether the app is what the person is looking at, and not only a film's little window (android.rs `in_front`); any thread. */
        @JvmStatic
        fun inFront(): Boolean = current.get()?.let { it.resumed && !it.isInPictureInPictureMode } ?: false

        /** For after the activity is gone: the process, and what it downloads, may outlive it. */
        @Volatile private var app: android.content.Context? = null

        /** Whether this run of the app has asked to show notifications. */
        private var askedToNotify = false
        private const val NOTIFY_REQUEST = 4712

        /**
         * Explicit picture-in-picture request for a player action (android.rs `enter_pip`).
         * Callable from any thread: captures the current activity here, then posts an asynchronous
         * request to the main thread with no wait or result. On execution the request is dropped
         * unless the activity is still the captured instance, playing, supported (TV is denied
         * through [pipSupported], as on the back-to-home path), not finishing/destroyed and not
         * already in PiP.
         */
        @JvmStatic
        fun enterPip() {
            val expected = current.get() ?: return
            main.post {
                val a = current.get()
                if (a === expected && playing && a.pipSupported() &&
                    !a.isFinishing && !a.isDestroyed && !a.isInPictureInPictureMode
                ) {
                    runCatching { a.enterPictureInPictureMode(a.pipParams()) }
                }
            }
        }

        /** The native QR scanner's camera permission (request code [CAMERA_REQUEST], as RuneView's patch uses). */
        private const val CAMERA_REQUEST = 4711

        @JvmStatic
        fun hasCameraPermission(): Boolean =
            current.get()?.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

        /** Posted to the main thread: Activity.requestPermissions is a main-thread call, and the native
         *  scanner asks from its own thread. No dialog when the permission is already granted. */
        @JvmStatic
        fun requestCameraPermission() {
            main.post {
                val a = current.get() ?: return@post
                if (a.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
                    a.requestPermissions(arrayOf(Manifest.permission.CAMERA), CAMERA_REQUEST)
                }
            }
        }

        /**
         * On a TV, asks for a display mode to suit [fps]. True when the display is switching.
         * Waits (on the caller's native thread, never the main thread) until the display
         * reports the requested mode active, up to ~1.5 s: `preferredDisplayModeId` only
         * requests the switch, and the HDMI retrain takes a few hundred ms (Fire TV log:
         * requested and applied within one frame interval of the first video frame), so
         * returning at request time let playback resume straight into the re-sync. The
         * player is paused as the switch is asked for; the native side settles briefly after this returns, then resumes it.
         */
        @JvmStatic
        fun matchFrameRate(fps: Float): Boolean {
            var switching = false
            val done = CountDownLatch(1)
            main.post {
                val a = current.get()
                var waiting = false
                if (a != null && a.isTv() && fps > 0f) {
                    // Only one active pane may drive a display-mode change: with two panes the
                    // other would stay paused after the matching opener resumes its own generation.
                    val only = a.soleActiveHost()
                    val id = if (only != null) runCatching { a.pickMode(fps) }.getOrNull() else null
                    if (only != null && id != null) {
                        // Only now: pausing before knowing whether a switch is needed made every film hitch as it began.
                        runCatching { only.holdForSwitch() }
                        runCatching { a.preferMode(id) }
                        switching = true
                        waiting = true
                        Thread {
                            try {
                                val deadline = System.currentTimeMillis() + 1500
                                while (System.currentTimeMillis() < deadline) {
                                    val modeId = runCatching { a.display()?.mode?.modeId }.getOrNull()
                                    if (modeId == id) break
                                    Thread.sleep(100)
                                }
                            } finally {
                                done.countDown()
                            }
                        }.start()
                    }
                }
                if (!waiting) done.countDown()
            }
            done.await(2, TimeUnit.SECONDS)
            return switching
        }

        // ---------------------------------------------------------------------------------------------------
        // Android player (resolved by android.rs `exo_*`; see ExoHost.kt). Each multiview slot is
        // one ExoHost with its own SurfaceView, ExoPlayer and generation fence. Control statics
        // post to the main thread (ExoPlayer is main-thread only) and swallow failures: a
        // missing Media3 class must fail only that slot's open, never crash the app. Snapshot/
        // tracks reads are volatile strings the host republishes, safe from any thread.
        // Signatures are fixed by android.rs; keep the two sides in step.

        private const val EXO_SLOTS = 4

        // Per-slot failure snapshot when a host cannot be created or opened, so one bad pane fails
        // only itself; read from Rust threads through exoSnapshot(slot). Cleared on a successful open.
        @Volatile private var exoErrors: List<String> = List(EXO_SLOTS) { "" }

        private fun setExoError(slot: Int, text: String) {
            if (slot !in 0 until EXO_SLOTS) return
            exoErrors = exoErrors.mapIndexed { i, old -> if (i == slot) text else old }
        }

        private fun exoError(slot: Int): String =
            if (slot in 0 until EXO_SLOTS) exoErrors.getOrElse(slot) { "" } else ""

        /** Runs [action] on the main thread against the host for [slot], if there is one. */
        private fun withExoHost(slot: Int, what: String, action: (ExoHost) -> Unit) {
            main.post {
                runCatching {
                    val a = current.get() ?: return@runCatching
                    if (slot !in 0 until EXO_SLOTS) return@runCatching
                    a.exoHosts.get(slot)?.let(action)
                }.onFailure { Log.e("jasktv-exo", "$what slot=$slot failed", it) }
            }
        }

        private fun openUnavailable(gen: Int, context: Context?): String {
            val text = context?.let { DEVICE_ERROR + Strings.exoUnavailable(it) }.orEmpty()
            // errorCode 4001 (decoder-init-failed): Rust shows this unsupported error directly
            // instead of spending its retries on it.
            return "$gen|0|-1|0|1|0|0|0|0|0|0|0|0|0|0|1000|0|0|0|4001|$text||"
        }

        @JvmStatic
        fun exoOpen(
            slot: Int, gen: Int, url: String, userAgent: String, startMs: Long, isLive: Boolean, audioLang: String,
            subsMode: Int, headers: String, fill: Boolean, audible: Boolean, volume: Float,
        ) {
            main.post {
                val a = current.get()
                if (slot !in 0 until EXO_SLOTS) {
                    Log.e("jasktv-exo", "exoOpen bad slot=$slot")
                    return@post
                }
                if (a == null) {
                    setExoError(slot, openUnavailable(gen, current.get()?.applicationContext ?: app))
                    return@post
                }
                // A close that arrived before the slot had a host must reject this open before
                // the host is built or any media is prepared.
                if (!a.exoFences[slot].allows(gen)) {
                    Log.i("jasktv-exo", "open rejected slot=$slot gen=$gen (closed/outdated)")
                    return@post
                }
                val host = runCatching { a.exoHostOrNull(slot) }
                    .onFailure { Log.e("jasktv-exo", "exo host $slot create failed", it) }
                    .getOrNull()
                val opened = if (host == null) {
                    false
                } else {
                    // Count this slot from now, then work the hold out again: a second pane opening while the app
                    // is away holds every pane, this one before it prepares.
                    a.exoAsked[slot] = true
                    a.syncHold()
                    // An audible open releases the old chosen pane's focus before the new one asks for it.
                    for (i in slotsToMuteBefore(EXO_SLOTS, slot, audible)) a.exoHosts.get(i)?.muteForOther()
                    runCatching {
                        host.open(gen, url, userAgent, startMs, isLive, audioLang, subsMode, headers, fill, audible, volume)
                    }.onFailure { Log.e("jasktv-exo", "exoOpen slot=$slot failed", it) }.isSuccess
                }
                setExoError(slot, if (opened) "" else openUnavailable(gen, a.applicationContext))
            }
        }

        @JvmStatic
        fun exoClose(slot: Int, gen: Int) {
            main.post {
                runCatching {
                    val a = current.get() ?: return@runCatching
                    if (slot !in 0 until EXO_SLOTS) return@runCatching
                    // Record the tombstone even when this slot has no host yet (close racing first open).
                    a.exoFences[slot].close(gen)
                    // Bounds stay: a retry closes the old generation and opens a new one in the same place.
                    val host = a.exoHosts.get(slot)
                    host?.close(gen)
                    // The slot stops counting once it has nothing open; a stale close of an older generation leaves a newer open counted.
                    if (host == null || !host.hasItem()) a.exoAsked[slot] = false
                }.onFailure { Log.e("jasktv-exo", "exoClose slot=$slot failed", it) }
            }
        }

        /** Closes every slot's current item, leaving the hosts attached and their players warm. */
        @JvmStatic
        fun exoCloseAll() {
            main.post {
                runCatching {
                    val a = current.get() ?: return@runCatching
                    for (slot in 0 until EXO_SLOTS) {
                        a.exoHosts.get(slot)?.closeCurrent()
                        a.exoAsked[slot] = false
                        a.resetBounds(slot)
                    }
                    exoErrors = List(EXO_SLOTS) { "" }
                }.onFailure { Log.e("jasktv-exo", "exoCloseAll failed", it) }
            }
        }

        @JvmStatic
        fun exoSetPlaying(slot: Int, gen: Int, on: Boolean) = withExoHost(slot, "exoSetPlaying") { it.setPlaying(gen, on) }

        @JvmStatic
        fun exoSeek(slot: Int, gen: Int, ms: Long) = withExoHost(slot, "exoSeek") { it.seek(gen, ms) }

        @JvmStatic
        fun exoSetSpeed(slot: Int, gen: Int, speed: Float) = withExoHost(slot, "exoSetSpeed") { it.setSpeed(gen, speed) }

        @JvmStatic
        fun exoSetVolume(slot: Int, gen: Int, volume: Float) = withExoHost(slot, "exoSetVolume") { it.setVolume(gen, volume) }

        @JvmStatic
        fun exoSetFill(slot: Int, gen: Int, fill: Boolean) = withExoHost(slot, "exoSetFill") { it.setFill(gen, fill) }

        @JvmStatic
        fun exoSetSubtitles(slot: Int, gen: Int, laterMs: Int, scale: Float, lift: Float, clear: Float) =
            withExoHost(slot, "exoSetSubtitles") { it.setSubtitles(gen, laterMs, scale, lift, clear) }

        @JvmStatic
        fun exoSelectTrack(slot: Int, gen: Int, kind: Int, groupIndex: Int, index: Int) =
            withExoHost(slot, "exoSelectTrack") { it.selectTrack(gen, kind, groupIndex, index) }

        /** Sets one slot's PlayerMemory caps (bytes for Wi-Fi and mobile data), even before its host exists. */
        @JvmStatic
        fun exoSetMemory(
            slot: Int, wifiAlone: Long, wifiBeside: Long, wifiTotal: Long,
            mobileAlone: Long, mobileBeside: Long, mobileTotal: Long,
        ) {
            if (slot !in 0 until EXO_SLOTS) return
            val limits = ExoMemoryLimits(wifiAlone, wifiBeside, wifiTotal, mobileAlone, mobileBeside, mobileTotal)
            main.post {
                runCatching {
                    val a = current.get() ?: return@runCatching
                    a.exoMemory[slot] = limits
                    a.exoHosts.get(slot)?.setMemoryLimits(limits)
                }.onFailure { Log.e("jasktv-exo", "exoSetMemory slot=$slot failed", it) }
            }
        }

        /** Only the chosen pane is audible; the others mute and drop audio focus before the new one asks. */
        @JvmStatic
        fun exoSetAudible(slot: Int, gen: Int, on: Boolean, volume: Float) {
            main.post {
                runCatching {
                    val a = current.get() ?: return@runCatching
                    if (slot !in 0 until EXO_SLOTS) return@runCatching
                    val host = a.exoHosts.get(slot)
                    if (on) {
                        if (host == null || !host.isCurrent(gen)) return@runCatching
                        for (i in slotsToMuteBefore(EXO_SLOTS, slot, true)) a.exoHosts.get(i)?.muteForOther()
                    }
                    host?.setAudible(gen, on, volume)
                }.onFailure { Log.e("jasktv-exo", "exoSetAudible slot=$slot failed", it) }
            }
        }

        /**
         * Forgets one slot's bounds so its host fills the frame. Rust calls this before a plain single open (no bounds
         * given), in order with [exoOpen]; [exoCloseAll] does it for every slot when Multiview ends. A retry never calls it.
         */
        @JvmStatic
        fun exoResetBounds(slot: Int) {
            main.post {
                runCatching {
                    val a = current.get() ?: return@runCatching
                    if (slot !in 0 until EXO_SLOTS) return@runCatching
                    a.resetBounds(slot)
                }.onFailure { Log.e("jasktv-exo", "exoResetBounds slot=$slot failed", it) }
            }
        }

        /** Fractional pane bounds (x, y, width, height of the frame), converted to pixels on the main thread. */
        @JvmStatic
        fun exoSetBounds(slot: Int, x: Float, y: Float, w: Float, h: Float) {
            main.post {
                runCatching {
                    val a = current.get() ?: return@runCatching
                    a.setBounds(slot, x, y, w, h)
                }.onFailure { Log.e("jasktv-exo", "exoSetBounds slot=$slot failed", it) }
            }
        }

        /** This slot's cached snapshot line ("" before its host exists, or the gen-tagged failure
         *  line when its host could not be created); see src/exo.rs. */
        @JvmStatic
        fun exoSnapshot(slot: Int): String {
            if (slot !in 0 until EXO_SLOTS) return ""
            return runCatching {
                val error = exoError(slot)
                if (error.isNotEmpty()) error
                else current.get()?.exoHosts?.get(slot)?.snapshotText.orEmpty()
            }.getOrDefault(exoError(slot))
        }

        /** This slot's cached track list ("" for none); see android.rs `exo_tracks`. */
        @JvmStatic
        fun exoTracks(slot: Int): String {
            if (slot !in 0 until EXO_SLOTS) return ""
            return runCatching { current.get()?.exoHosts?.get(slot)?.tracksString ?: "" }.getOrDefault("")
        }
    }
}

/** Fractional pane bounds for one slot; null means fill the frame, as single playback always did. */
internal class PaneBounds {
    private var bounds: FloatArray? = null

    fun set(x: Float, y: Float, w: Float, h: Float) {
        fun unit(v: Float): Float = if (v.isNaN()) 0f else v.coerceIn(0f, 1f)
        val bx = unit(x)
        val by = unit(y)
        val bw = unit(w).coerceAtMost(1f - bx)
        val bh = unit(h).coerceAtMost(1f - by)
        bounds = floatArrayOf(bx, by, bw, bh)
    }

    /** Forgets the bounds when the app says so (Multiview ended, or a plain single open); a close or retry never does. */
    fun reset() { bounds = null }

    fun fractions(): FloatArray? = bounds?.copyOf()

    val full: Boolean
        get() {
            val b = bounds ?: return true
            return b[0] <= 0.0001f && b[1] <= 0.0001f && b[0] + b[2] >= 0.9999f && b[1] + b[3] >= 0.9999f
        }
}

/** Which hosts' video surfaces are raised on the media layer: only the full-screen slot, if any. */
internal fun surfaceOverlayFlags(slots: Int, raised: Int): BooleanArray = BooleanArray(slots) { it == raised }

/** The one active slot, or -1 when zero or several panes are active. */
internal fun soleActiveSlot(active: BooleanArray): Int {
    var found = -1
    for (i in active.indices) {
        if (!active[i]) continue
        if (found >= 0) return -1
        found = i
    }
    return found
}

/** While out of sight: hold once two or more panes are asked for, and keep holding until back in sight; one pane keeps the single-player policy. */
internal fun holdsPanes(outOfSight: Boolean, askedPanes: Int, alreadyHeld: Boolean): Boolean = outOfSight && (alreadyHeld || askedPanes > 1)

/** How far a host moves sideways: out of the frame while another slot is full screen, else in place. */
internal fun hiddenOffsetX(raised: Int, slot: Int, frameWidth: Int): Float = if (raised >= 0 && raised != slot) frameWidth.toFloat() else 0f

/** Slots whose sound must be released before [chosen] takes audio focus; none when muting. */
internal fun slotsToMuteBefore(slots: Int, chosen: Int, on: Boolean): IntArray =
    if (!on) IntArray(0) else IntArray(slots) { it }.filter { it != chosen }.toIntArray()

/** Checks for the JaskActivity multiview rules above; no device needed. */
internal object JaskActivityRulesTest {
    fun onlyAnExplicitResetForgetsBoundsForTheNextSingleOpen() {
        val bounds = PaneBounds()
        bounds.set(0f, 0f, 0.5f, 1f)
        check(bounds.fractions() != null && !bounds.full)
        bounds.reset()
        check(bounds.fractions() == null && bounds.full)
    }

    fun explicitBoundsForTheNextOpenSurviveAfterClose() {
        val bounds = PaneBounds()
        bounds.set(0f, 0f, 0.5f, 1f)
        bounds.reset()
        bounds.set(0f, 0f, 1f, 0.5f) // supplied for the next open
        check(bounds.fractions()?.get(3) == 0.5f)
    }

    fun surfaceOverlayFollowsTheChosenFullScreenSlotNotCreationOrder() {
        check(surfaceOverlayFlags(4, 0).contentEquals(booleanArrayOf(true, false, false, false)))
        check(surfaceOverlayFlags(4, 1).contentEquals(booleanArrayOf(false, true, false, false)))
        check(surfaceOverlayFlags(4, -1).contentEquals(booleanArrayOf(false, false, false, false)))
    }

    fun frameRateSwitchOnlyWithOneActivePane() {
        check(soleActiveSlot(booleanArrayOf(false, true, false, false)) == 1)
        check(soleActiveSlot(booleanArrayOf(true, true, false, false)) == -1)
        check(soleActiveSlot(booleanArrayOf(false, false, false, false)) == -1)
    }

    fun multiviewHoldsAwayAndInPictureButSingleDoesNot() {
        check(holdsPanes(true, 2, false))
        check(holdsPanes(true, 3, false))
        check(!holdsPanes(true, 1, false))
        check(!holdsPanes(true, 0, false))
        // A second pane asked for while away holds them all, and the hold stays until back in sight.
        check(holdsPanes(true, 1, true))
        check(!holdsPanes(false, 2, true))
    }

    fun otherPanesLeaveTheFrameWhileOneIsFullScreen() {
        check(hiddenOffsetX(1, 0, 1000) == 1000f)
        check(hiddenOffsetX(1, 1, 1000) == 0f)
        check(hiddenOffsetX(-1, 0, 1000) == 0f)
    }

    fun soundChangeMutesOldPanesBeforeTheNewChosenOne() {
        check(slotsToMuteBefore(4, 1, true).contentEquals(intArrayOf(0, 2, 3)))
        check(slotsToMuteBefore(4, 1, false).isEmpty())
    }
}
