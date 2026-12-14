package app.opentv.ui

internal actual fun postToMain(block: () -> Unit) { android.os.Handler(android.os.Looper.getMainLooper()).post(block) }
