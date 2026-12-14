package app.opentv.ui

internal actual fun postToMain(block: () -> Unit) { javax.swing.SwingUtilities.invokeLater(block) }
