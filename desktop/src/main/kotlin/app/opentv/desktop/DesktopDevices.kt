/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.VolumeDown
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody.Companion.toRequestBody

/*
 * Your other devices and their remote, as the phone's Devices sheet (JaskDevices.kt) shows them. The desktop doesn't
 * join the devices' Wi-Fi link itself: the jaskTV server on this PC is already a member of it, so it reports what each
 * device is playing and passes remote presses on (GET /api/devices, POST /api/devices/<id>/command).
 */

private val Ink = Color(0xFFF4F1ED)
private val Dim = Color(0xFFA6A29E)
private val Live = Color(0xFF7BD88F)

data class DevicePresence(val title: String?, val detail: String?, val kind: String?, val positionMs: Long?, val durationMs: Long?,
    val playing: Boolean, val remote: Boolean, val received: Long)
data class Device(val id: String, val name: String, val kind: String, val near: Boolean, val lastSeen: Long, val presence: DevicePresence?)

object Devices {
    private val http = okhttp3.OkHttpClient.Builder().connectTimeout(2, java.util.concurrent.TimeUnit.SECONDS)
        .readTimeout(8, java.util.concurrent.TimeUnit.SECONDS).build()

    private fun JsonObject.str(k: String) = (this[k] as? JsonPrimitive)?.takeIf { it.isString }?.content
    private fun JsonObject.long(k: String) = (this[k] as? JsonPrimitive)?.longOrNull
    private fun JsonObject.bool(k: String) = (this[k] as? JsonPrimitive)?.booleanOrNull ?: false

    suspend fun list(): List<Device>? = withContext(Dispatchers.IO) {
        runCatching {
            http.newCall(okhttp3.Request.Builder().url("${ServerMedia.BASE}/api/devices").build()).execute().use { r ->
                if (!r.isSuccessful) return@use null
                (Json.parseToJsonElement(r.body!!.string()) as? JsonArray)?.mapNotNull { it as? JsonObject }?.map { d ->
                    val p = d["presence"] as? JsonObject
                    Device(d.str("id") ?: "", d.str("name") ?: "Device", d.str("kind") ?: "phone", d.bool("near"), d.long("lastSeen") ?: 0,
                        p?.let { DevicePresence(it.str("title"), it.str("detail"), it.str("kind"), it.long("positionMs"), it.long("durationMs"),
                            it.bool("playing"), it.bool("remote"), it.long("received") ?: 0) })
                }
            }
        }.getOrNull()
    }

    /** One remote press: the app's RemoteCommand ({type, key?, ms?}). False when the device isn't reachable. */
    suspend fun send(device: String, type: String, key: Int? = null, ms: Long? = null): Boolean = withContext(Dispatchers.IO) {
        val body = buildJsonObject { put("type", type); key?.let { put("key", it) }; ms?.let { put("ms", it) } }
        runCatching {
            http.newCall(okhttp3.Request.Builder().url("${ServerMedia.BASE}/api/devices/$device/command")
                .post(body.toString().toRequestBody("application/json".toMediaType())).build()).execute().use { it.isSuccessful }
        }.getOrDefault(false)
    }

}

/** How far through, moving on from the last report while it plays. */
private fun progressOf(p: DevicePresence): Float? {
    val dur = p.durationMs?.takeIf { it > 0 } ?: return null
    val pos = (p.positionMs ?: return null) + if (p.playing) System.currentTimeMillis() - p.received else 0
    return (pos.toFloat() / dur).coerceIn(0f, 1f)
}

/** The sidebar's Devices row: shown when the account has other devices, with a green dot while one is playing. */
@Composable
fun DevicesRow() {
    var devices by remember { mutableStateOf<List<Device>>(emptyList()) }
    var open by remember { mutableStateOf(false) }
    LaunchedEffect(open) { while (true) { Devices.list()?.let { devices = it }; delay(if (open) 1_000 else 30_000) } }
    if (devices.isEmpty()) return
    val busy = devices.any { it.presence?.title != null }
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    Row(Modifier.fillMaxWidth().height(44.dp).clip(RoundedCornerShape(12.dp)).background(Color.White.copy(alpha = if (hovered) .08f else 0f))
        .hoverable(interaction).pointerHoverIcon(PointerIcon.Hand).clickable(interaction, null) { open = true }
        .padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        Box {
            Icon(Icons.Filled.Devices, null, tint = Color(0xFFD8D8D8), modifier = Modifier.size(20.dp))
            if (busy) Box(Modifier.align(Alignment.TopEnd).offset(3.dp, (-2).dp).size(7.dp).clip(CircleShape).background(Live))
        }
        Spacer(Modifier.width(14.dp))
        Text("Devices", color = Color(0xFFE8E8E8), fontSize = 15.sp)
    }
    if (open) DevicesSheet(devices) { open = false }
}

@Composable
private fun DevicesSheet(devices: List<Device>, onClose: () -> Unit) {
    var remoteFor by remember { mutableStateOf<String?>(null) }
    // Ticks so progress bars move between reports.
    var tick by remember { mutableLongStateOf(0L) }
    LaunchedEffect(Unit) { while (true) { delay(500); tick++ } }
    Popup(alignment = Alignment.Center, onDismissRequest = onClose, properties = PopupProperties(focusable = true)) {
        Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = .45f))
            .clickable(remember { MutableInteractionSource() }, null, onClick = onClose), contentAlignment = Alignment.Center) {
            Column(Modifier.widthIn(max = 520.dp).fillMaxWidth().padding(16.dp).clip(RoundedCornerShape(28.dp))
                .background(Color(0xF21C1B1A)).clickable(remember { MutableInteractionSource() }, null) {}
                .padding(20.dp).verticalScroll(rememberScrollState())) {
                @Suppress("UNUSED_EXPRESSION") tick
                val remote = devices.firstOrNull { it.id == remoteFor }
                if (remote != null) { RemotePad(remote) { remoteFor = null }; return@Column }
                Text("Devices", color = Ink, fontSize = 22.sp, fontWeight = FontWeight.SemiBold)
                Spacer(Modifier.height(4.dp))
                Text("The remote works for devices on the same network as this PC's jaskTV server.", color = Dim, fontSize = 12.sp)
                Spacer(Modifier.height(12.dp))
                for (d in devices.sortedByDescending { (if (it.near) 1L shl 62 else 0L) + it.lastSeen }) {
                    DeviceRow(d)
                    if (d.near) Row(Modifier.padding(start = 52.dp, bottom = 14.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Chip("Remote") { remoteFor = d.id }
                    } else Spacer(Modifier.height(10.dp))
                }
            }
        }
    }
}

@Composable
private fun DeviceRow(d: Device) {
    val p = d.presence
    Row(Modifier.fillMaxWidth().padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(if (d.kind == "tv") Icons.Filled.Tv else Icons.Filled.PhoneAndroid, null, Modifier.size(28.dp), tint = if (d.near) Ink else Dim)
        Spacer(Modifier.width(16.dp))
        Column(Modifier.weight(1f)) {
            Text(d.name, color = Ink, fontSize = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val where = if (d.near) "On this network" else "Away · seen " + ago(d.lastSeen)
            val what = p?.title?.let { (if (p.playing || p.kind == "live") "Playing · " else "Paused · ") + it + (p.detail?.let { x -> " · $x" } ?: "") }
            Text(what ?: where, color = if (what != null) Ink else Dim, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (what != null) {
                Text(where, color = Dim, fontSize = 11.sp)
                progressOf(p)?.let { LinearProgressIndicator({ it }, Modifier.fillMaxWidth().padding(top = 4.dp).height(3.dp).clip(CircleShape),
                    color = Ink, trackColor = Color.White.copy(alpha = .15f)) }
            }
        }
    }
}

private fun ago(at: Long): String {
    val s = (System.currentTimeMillis() - at) / 1000
    return when { at <= 0 -> "a while ago"; s < 60 -> "just now"; s < 3600 -> "${s / 60} min ago"; s < 86_400 -> "${s / 3600} h ago"; else -> "${s / 86_400} days ago" }
}

@Composable
private fun Chip(label: String, onClick: () -> Unit) =
    Text(label, Modifier.clip(RoundedCornerShape(50)).background(Color.White.copy(alpha = .1f)).pointerHoverIcon(PointerIcon.Hand)
        .clickable(onClick = onClick).padding(horizontal = 14.dp, vertical = 8.dp), color = Ink, fontSize = 14.sp, fontWeight = FontWeight.Medium)

// Android key codes the TV app takes from the remote (android.view.KeyEvent).
private const val KEY_BACK = 4; private const val KEY_UP = 19; private const val KEY_DOWN = 20; private const val KEY_LEFT = 21
private const val KEY_RIGHT = 22; private const val KEY_OK = 23; private const val KEY_MENU = 82; private const val KEY_CH_UP = 166
private const val KEY_CH_DOWN = 167; private const val KEY_GUIDE = 172

/** The remote: arrows and OK, back and menu, play/pause and skip, volume and channel, as on the phone. */
@Composable
private fun ColumnScope.RemotePad(d: Device, onBack: () -> Unit) {
    val scope = rememberCoroutineScope()
    var lost by remember { mutableStateOf(false) }
    val p = d.presence
    fun press(type: String, key: Int? = null, ms: Long? = null) = scope.launch { lost = !Devices.send(d.id, type, key, ms) }
    fun key(code: Int) = press("key", key = code)
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(40.dp).clip(CircleShape).pointerHoverIcon(PointerIcon.Hand).clickable(onClick = onBack), contentAlignment = Alignment.Center) {
            Icon(Icons.AutoMirrored.Filled.ArrowBack, "Devices", tint = Ink)
        }
        Spacer(Modifier.width(8.dp))
        Column(Modifier.weight(1f)) {
            Text(d.name, color = Ink, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
            Text(p?.title?.let { it + (p.detail?.let { x -> " · $x" } ?: "") } ?: "Nothing playing", color = Dim, fontSize = 13.sp,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
    p?.let { progressOf(it) }?.let { LinearProgressIndicator({ it }, Modifier.fillMaxWidth().padding(vertical = 8.dp).height(3.dp).clip(CircleShape),
        color = Ink, trackColor = Color.White.copy(alpha = .15f)) }
    if (!d.near || lost) Text("Not on this network right now. The remote comes back as soon as it is.",
        Modifier.padding(vertical = 8.dp), color = Color(0xFFFFB4A9), fontSize = 12.sp)
    if (p != null && !p.remote && d.near) Text("Open jaskTV on ${d.name} to use the arrows.", color = Dim, fontSize = 12.sp)
    Spacer(Modifier.height(16.dp))
    Box(Modifier.align(Alignment.CenterHorizontally).size(232.dp).clip(CircleShape).background(Color.White.copy(alpha = .07f))) {
        PadKey(Icons.Filled.KeyboardArrowUp, "Up", Modifier.align(Alignment.TopCenter)) { key(KEY_UP) }
        PadKey(Icons.Filled.KeyboardArrowDown, "Down", Modifier.align(Alignment.BottomCenter)) { key(KEY_DOWN) }
        PadKey(Icons.Filled.KeyboardArrowLeft, "Left", Modifier.align(Alignment.CenterStart)) { key(KEY_LEFT) }
        PadKey(Icons.Filled.KeyboardArrowRight, "Right", Modifier.align(Alignment.CenterEnd)) { key(KEY_RIGHT) }
        Box(Modifier.align(Alignment.Center).size(92.dp).clip(CircleShape).background(Color.White.copy(alpha = .14f))
            .pointerHoverIcon(PointerIcon.Hand).clickable { key(KEY_OK) }, contentAlignment = Alignment.Center) {
            Text("OK", color = Ink, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
        }
    }
    Spacer(Modifier.height(16.dp))
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
        RoundKey(Icons.AutoMirrored.Filled.ArrowBack, "Back") { key(KEY_BACK) }
        RoundKey(Icons.Filled.Menu, "Menu") { key(KEY_MENU) }
        RoundKey(Icons.Filled.Cast, "Guide") { key(KEY_GUIDE) }
    }
    Spacer(Modifier.height(12.dp))
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
        RoundKey(Icons.Filled.FastRewind, "Back 10 seconds") { press("seek", ms = -10_000) }
        RoundKey(if (p?.playing == true) Icons.Filled.Pause else Icons.Filled.PlayArrow, "Play or pause", big = true) { press("playPause") }
        RoundKey(Icons.Filled.FastForward, "Forward 10 seconds") { press("seek", ms = 10_000) }
    }
    Spacer(Modifier.height(12.dp))
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
        RoundKey(Icons.AutoMirrored.Filled.VolumeDown, "Volume down") { press("volume", ms = -1) }
        RoundKey(Icons.AutoMirrored.Filled.VolumeUp, "Volume up") { press("volume", ms = 1) }
        RoundKey(Icons.Filled.KeyboardArrowDown, "Channel down") { key(KEY_CH_DOWN) }
        RoundKey(Icons.Filled.KeyboardArrowUp, "Channel up") { key(KEY_CH_UP) }
    }
}

@Composable
private fun PadKey(icon: ImageVector, label: String, modifier: Modifier, onClick: () -> Unit) =
    Box(modifier.size(72.dp).clip(CircleShape).pointerHoverIcon(PointerIcon.Hand).clickable(onClick = onClick), contentAlignment = Alignment.Center) {
        Icon(icon, label, Modifier.size(36.dp), tint = Ink)
    }

@Composable
private fun RoundKey(icon: ImageVector, label: String, big: Boolean = false, onClick: () -> Unit) =
    TooltipArea(label) {
        Box(Modifier.size(if (big) 68.dp else 56.dp).clip(CircleShape).background(Color.White.copy(alpha = if (big) .18f else .08f))
            .pointerHoverIcon(PointerIcon.Hand).clickable(onClick = onClick), contentAlignment = Alignment.Center) {
            Icon(icon, label, Modifier.size(if (big) 34.dp else 26.dp), tint = Ink)
        }
    }
