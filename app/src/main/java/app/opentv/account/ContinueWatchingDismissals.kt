package app.opentv.account

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow

/** A title is hidden through its last viewing activity; watching again makes it visible. */
object ContinueWatchingDismissals {
    private var prefs: android.content.SharedPreferences? = null
    private val _cutoffs = MutableStateFlow<Map<String, Long>>(emptyMap())
    val cutoffs = _cutoffs.asStateFlow()

    fun init(context: Context) {
        if (prefs != null) return
        prefs = context.getSharedPreferences("jask_continue_dismissals", Context.MODE_PRIVATE)
        _cutoffs.value = prefs?.all.orEmpty().mapNotNull { (key, value) ->
            (value as? Long)?.let { key to it }
        }.toMap()
    }

    @Synchronized
    fun dismiss(profile: Long, identity: String, at: Long) {
        if (identity.isBlank() || at <= 0) return
        val key = "$profile|$identity"
        if ((_cutoffs.value[key] ?: 0L) >= at) return
        _cutoffs.value = _cutoffs.value + (key to at)
        prefs?.edit()?.putLong(key, at)?.apply()
    }
}
