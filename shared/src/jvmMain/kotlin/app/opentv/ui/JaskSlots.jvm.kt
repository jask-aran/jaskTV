package app.opentv.ui

import androidx.compose.ui.focus.FocusRequester

internal actual fun requestJaskSlotFocus(requester: FocusRequester): Boolean {
    requester.requestFocus()
    return true
}
