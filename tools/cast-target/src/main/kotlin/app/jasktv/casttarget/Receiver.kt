package app.jasktv.casttarget

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Handler
import android.os.Looper
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.OutputStream
import java.net.ServerSocket
import java.net.Socket
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.util.Collections
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext

const val BASE = "urn:x-cast:com.google.cast."
const val CONNECTION = BASE + "tp.connection"
const val HEARTBEAT = BASE + "tp.heartbeat"
const val RECEIVER = BASE + "receiver"
const val MEDIA = BASE + "media"
/** Google's player for whatever has no app of its own there, the only one that opens here. */
private const val PLAYER = "CC1AD845"

/** The Cast side: announced on the home network, a TLS server, and its envelopes. [heard] gets what is for the player. */
class Receiver(private val context: Context, private val name: String, private var volume: Double, private val heard: (String?, JSONObject, (JSONObject) -> Unit) -> Unit) {
    private val main = Handler(Looper.getMainLooper())
    private val lines = Collections.newSetFromMap(ConcurrentHashMap<Line, Boolean>())
    private val nsd = context.getSystemService(Context.NSD_SERVICE) as NsdManager
    private var server: ServerSocket? = null
    @Volatile private var session: String? = null

    private val announced = object : NsdManager.RegistrationListener {
        override fun onServiceRegistered(i: NsdServiceInfo) {}
        override fun onRegistrationFailed(i: NsdServiceInfo, e: Int) {}
        override fun onServiceUnregistered(i: NsdServiceInfo) {}
        override fun onUnregistrationFailed(i: NsdServiceInfo, e: Int) {}
    }

    fun start() {
        // Any port: the usual one, 8009, is taken on a Fire TV. Senders go by what is announced.
        val s = context().serverSocketFactory.createServerSocket(0).also { server = it }
        val kept = context.getSharedPreferences("target", Context.MODE_PRIVATE)
        val id = kept.getString("id", null) ?: UUID.randomUUID().toString().replace("-", "").also { kept.edit().putString("id", it).apply() }
        nsd.registerService(NsdServiceInfo().apply {
            serviceName = "cast-target-" + id.take(8); serviceType = "_googlecast._tcp"; port = s.localPort
            // Bit 0 of `ca`: it has a picture.
            for ((k, v) in listOf("id" to id, "fn" to name, "md" to "jaskTV Cast", "ve" to "05", "ca" to "5", "st" to "0")) setAttribute(k, v)
        }, NsdManager.PROTOCOL_DNS_SD, announced)
        Thread { while (true) { val c = runCatching { s.accept() }.getOrNull() ?: break; Thread { Line(c).run() }.start() } }.start()
    }

    fun stop() {
        runCatching { nsd.unregisterService(announced) }
        runCatching { server?.close() }
        // The senders hear that it closed, rather than nothing.
        session = null
        lines.forEach { it.say("receiver-0", "*", RECEIVER, status()); it.finish() }
    }

    fun tell(from: String, about: String, what: JSONObject) = lines.forEach { if (from in it.open) it.say(from, "*", about, what) }

    /** A key made in this device's own store, with a certificate that says nothing: senders like ours ask for no more. */
    private fun context(): SSLContext {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        if (!store.containsAlias("cast")) KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore").run {
            initialize(KeyGenParameterSpec.Builder("cast", KeyProperties.PURPOSE_SIGN).setDigests(KeyProperties.DIGEST_NONE, KeyProperties.DIGEST_SHA256, KeyProperties.DIGEST_SHA384, KeyProperties.DIGEST_SHA512).build())
            generateKeyPair()
        }
        val keys = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply { init(store, null) }
        return SSLContext.getInstance("TLS").apply { init(keys.keyManagers, null, null) }
    }

    private fun status(request: Int = 0): JSONObject {
        val apps = JSONArray()
        session?.let { apps.put(JSONObject().put("appId", PLAYER).put("displayName", "Default Media Receiver").put("sessionId", it).put("transportId", it).put("statusText", "")
            .put("isIdleScreen", false).put("namespaces", JSONArray().put(JSONObject().put("name", MEDIA)))) }
        return JSONObject().put("type", "RECEIVER_STATUS").put("requestId", request).put("status", JSONObject().put("applications", apps).put("volume", JSONObject().put("level", volume).put("muted", false)))
    }

    private inner class Line(private val socket: Socket) {
        /** Whom of ours this sender has opened a connection to. */
        val open: MutableSet<String> = Collections.newSetFromMap(ConcurrentHashMap())
        // The player speaks from the main thread, which may not wait for the network.
        private val writer = Executors.newSingleThreadExecutor()
        private var out: OutputStream? = null

        /** Closes once all that was to be said is. */
        fun finish() { runCatching { writer.execute(::close) } }

        fun close() { runCatching { socket.close() } }

        fun run() {
            try {
                val from = DataInputStream(socket.getInputStream().buffered())
                out = socket.getOutputStream()
                lines.add(this)
                while (true) {
                    val n = from.readInt()
                    if (n !in 0..(1 shl 20)) break
                    came(ByteArray(n).also(from::readFully))
                }
            } catch (_: Exception) {
            } finally { lines.remove(this); writer.shutdown(); close() }
        }

        fun say(from: String, to: String, about: String, what: JSONObject) {
            val b = ByteArrayOutputStream()
            fun num(v: Int) { var x = v; while (x > 127) { b.write(x and 127 or 128); x = x ushr 7 }; b.write(x) }
            b.write(8); b.write(0)
            for ((tag, s) in listOf(0x12 to from, 0x1a to to, 0x22 to about)) { val u = s.toByteArray(); b.write(tag); num(u.size); b.write(u) }
            val u = what.toString().toByteArray(); b.write(0x28); b.write(0); b.write(0x32); num(u.size); b.write(u)
            val n = b.size()
            runCatching { writer.execute { try { out?.run { write(byteArrayOf((n ushr 24).toByte(), (n ushr 16).toByte(), (n ushr 8).toByte(), n.toByte()) + b.toByteArray()); flush() } } catch (_: Exception) { close() } } }
        }

        private fun came(b: ByteArray) {
            var i = 0
            fun num(): Int { var v = 0; var s = 0; while (true) { val x = b[i++].toInt(); v = v or ((x and 127) shl s); s += 7; if (x >= 0) return v } }
            val said = HashMap<Int, String>()
            while (i < b.size) {
                val tag = num()
                if (tag and 7 == 0) { num(); continue }
                val n = num(); said[tag shr 3] = String(b, i, n); i += n
            }
            val sender = said[2] ?: return
            val to = said[3] ?: return
            val about = said[4] ?: return
            // Google's own apps ask for its certificate first, in bytes. There is none here, and they leave.
            val what = runCatching { JSONObject(said[6] ?: "") }.getOrNull() ?: return
            val request = what.optInt("requestId")
            val back = { v: JSONObject -> say(to, sender, about, v) }
            when (about) {
                CONNECTION -> if (what.optString("type") == "CONNECT") open.add(to) else if (what.optString("type") == "CLOSE") open.remove(to)
                HEARTBEAT -> if (what.optString("type") == "PING") back(JSONObject().put("type", "PONG"))
                RECEIVER -> when (what.optString("type")) {
                    "GET_STATUS" -> back(status(request))
                    "GET_APP_AVAILABILITY" -> back(JSONObject().put("requestId", request).put("responseType", "GET_APP_AVAILABILITY").put("availability", JSONObject().apply {
                        val ids = what.optJSONArray("appId") ?: JSONArray(); for (k in 0 until ids.length()) put(ids.getString(k), if (ids.getString(k) == PLAYER) "APP_AVAILABLE" else "APP_UNAVAILABLE") }))
                    "LAUNCH" -> if (what.optString("appId") == PLAYER) { if (session == null) { session = UUID.randomUUID().toString(); main.post { heard(null, JSONObject().put("type", "OPENED")) {} } }; all(request) }
                        else back(JSONObject().put("type", "LAUNCH_ERROR").put("requestId", request).put("reason", "NOT_FOUND"))
                    "STOP" -> { if (what.optString("sessionId") == session) { session = null; main.post { heard(null, JSONObject().put("type", "STOPPED")) {} } }; all(request) }
                    "SET_VOLUME" -> { what.optJSONObject("volume")?.optDouble("level")?.takeIf { !it.isNaN() }?.let { v -> volume = v.coerceIn(0.0, 1.0); main.post { heard(null, JSONObject().put("type", "VOLUME").put("level", volume)) {} } }; all(request) }
                }
                MEDIA -> if (to == session && to in open) main.post { heard(to, what, back) }
            }
        }

        private fun all(request: Int) = tell("receiver-0", RECEIVER, status(request))
    }
}
