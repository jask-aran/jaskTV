/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Remove
import androidx.compose.material.icons.outlined.CropSquare
import androidx.compose.material.icons.outlined.FilterNone
import androidx.compose.material3.Icon
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.FrameWindowScope
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.window.WindowPlacement
import androidx.compose.ui.window.WindowState
import java.awt.Cursor
import java.awt.GraphicsEnvironment
import java.awt.MouseInfo

/**
 * The window's own frame, drawn on the app's surface instead of Windows' title bar: minimise, maximise and close at
 * the top right (Windows' sizes and its red close), a strip along the top to drag the window by (double-click
 * maximises), and thin edges to resize it from. Maximised, it stops at the taskbar.
 */
@Composable
fun FrameWindowScope.WindowFrame(state: WindowState, onClose: () -> Unit) {
    val maximised = state.placement == WindowPlacement.Maximized
    fun toggleMaximised() {
        // An undecorated window maximised covers the taskbar unless told where the screen's usable area ends.
        window.maximizedBounds = GraphicsEnvironment.getLocalGraphicsEnvironment().maximumWindowBounds
        state.placement = if (maximised) WindowPlacement.Floating else WindowPlacement.Maximized
    }
    Box(Modifier.fillMaxSize()) {
        // Drag strip: the top 34dp, left of the buttons. A press hands the move to Windows (as its own title bar
        // does), so the window follows the pointer at the screen's rate and snaps to edges. A maximised window is
        // restored under the pointer first. Double-click maximises.
        Box(Modifier.fillMaxWidth().height(34.dp).padding(end = 138.dp)
            .pointerInput(Unit) { detectTapGestures(onDoubleTap = { toggleMaximised() }) }
            .pointerInput(Unit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    val from = MouseInfo.getPointerInfo()?.location ?: return@awaitEachGesture
                    if (state.placement != WindowPlacement.Maximized) { NativeFrame.begin(window, NativeFrame.CAPTION); return@awaitEachGesture }
                    // Maximised: wait for a real drag (a double-click must still reach the tap detector), then restore.
                    while (true) {
                        val event = awaitPointerEvent()
                        if (event.changes.none { it.pressed }) return@awaitEachGesture
                        val now = MouseInfo.getPointerInfo()?.location ?: continue
                        if (now.distance(from) < 6) continue
                        val fraction = (from.x - window.x).toDouble() / window.width
                        state.placement = WindowPlacement.Floating
                        window.setLocation((now.x - fraction * state.size.width.value).toInt(), window.y)
                        NativeFrame.begin(window, NativeFrame.CAPTION)
                        return@awaitEachGesture
                    }
                }
            })
        Row(Modifier.align(Alignment.TopEnd)) {
            Caption(Icons.Filled.Remove, "Minimise") { state.isMinimized = true }
            Caption(if (maximised) Icons.Outlined.FilterNone else Icons.Outlined.CropSquare, if (maximised) "Restore" else "Maximise") { toggleMaximised() }
            Caption(Icons.Filled.Close, "Close", close = true, onClick = onClose)
        }
        if (!maximised) CompositionLocalProvider(LocalFrameWindow provides window) { ResizeEdges() }
    }
}

@Composable
private fun Caption(icon: ImageVector, label: String, close: Boolean = false, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val hovered by interaction.collectIsHoveredAsState()
    TooltipArea(label) {
        Box(Modifier.size(46.dp, 34.dp).background(when { hovered && close -> Color(0xFFC42B1C); hovered -> Color.White.copy(alpha = .1f); else -> Color.Transparent })
            .hoverable(interaction).clickable(interaction, null, onClick = onClick), contentAlignment = Alignment.Center) {
            Icon(icon, label, tint = Color.White.copy(alpha = if (hovered) 1f else .82f), modifier = Modifier.size(if (icon == Icons.Filled.Close) 18.dp else 15.dp))
        }
    }
}

/** Resize handles: 5dp along each edge, 12dp at each corner. */
@Composable
private fun FrameWindowScope.ResizeEdges() {
    val edge = 5.dp
    val corner = 12.dp
    Box(Modifier.fillMaxSize()) {
        Box(Modifier.align(Alignment.TopCenter).fillMaxWidth().height(edge).padding(horizontal = corner).resizer(top = true, cursor = Cursor.N_RESIZE_CURSOR))
        Box(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(edge).padding(horizontal = corner).resizer(bottom = true, cursor = Cursor.S_RESIZE_CURSOR))
        Box(Modifier.align(Alignment.CenterStart).fillMaxHeight().width(edge).padding(vertical = corner).resizer(left = true, cursor = Cursor.W_RESIZE_CURSOR))
        Box(Modifier.align(Alignment.CenterEnd).fillMaxHeight().width(edge).padding(top = 34.dp, bottom = corner).resizer(right = true, cursor = Cursor.E_RESIZE_CURSOR))
        Box(Modifier.align(Alignment.TopStart).size(corner).resizer(left = true, top = true, cursor = Cursor.NW_RESIZE_CURSOR))
        Box(Modifier.align(Alignment.BottomStart).size(corner).resizer(left = true, bottom = true, cursor = Cursor.SW_RESIZE_CURSOR))
        Box(Modifier.align(Alignment.BottomEnd).size(corner).resizer(right = true, bottom = true, cursor = Cursor.SE_RESIZE_CURSOR))
    }
}

/** An edge or corner: a press hands the resize to Windows (its own sizing loop, as with a normal frame). */
@Composable
private fun Modifier.resizer(left: Boolean = false, top: Boolean = false, right: Boolean = false, bottom: Boolean = false, cursor: Int): Modifier {
    val window = (LocalFrameWindow.current ?: return this)
    val hit = when {
        top && left -> NativeFrame.TOPLEFT; top && right -> NativeFrame.TOPRIGHT; bottom && left -> NativeFrame.BOTTOMLEFT
        bottom && right -> NativeFrame.BOTTOMRIGHT; left -> NativeFrame.LEFT; right -> NativeFrame.RIGHT; top -> NativeFrame.TOP
        else -> NativeFrame.BOTTOM
    }
    return pointerHoverIcon(PointerIcon(Cursor(cursor))).pointerInput(Unit) {
        awaitEachGesture { awaitFirstDown(requireUnconsumed = false).consume(); NativeFrame.begin(window, hit) }
    }
}

/**
 * Windows' own move and resize for the undecorated window: the same message a press on a title bar or frame edge
 * sends (WM_NCLBUTTONDOWN with the hit-test code), posted so the app's thread keeps drawing while Windows runs the
 * loop. Elsewhere (Linux, macOS) nothing happens.
 */
private object NativeFrame {
    const val CAPTION = 2; const val LEFT = 10; const val RIGHT = 11; const val TOP = 12; const val TOPLEFT = 13
    const val TOPRIGHT = 14; const val BOTTOM = 15; const val BOTTOMLEFT = 16; const val BOTTOMRIGHT = 17
    @Suppress("FunctionName")
    private interface User32 : com.sun.jna.Library {
        fun ReleaseCapture(): Boolean
        fun PostMessageW(hwnd: com.sun.jna.Pointer, msg: Int, wParam: com.sun.jna.Pointer?, lParam: com.sun.jna.Pointer?): Boolean
    }
    private val user32: User32? by lazy {
        if (!System.getProperty("os.name").startsWith("Windows")) null
        else runCatching { com.sun.jna.Native.load("user32", User32::class.java) }.getOrNull()
    }
    fun begin(window: java.awt.Window, hit: Int) {
        val u = user32 ?: return
        val hwnd = runCatching { com.sun.jna.Native.getWindowPointer(window) }.getOrNull() ?: return
        val p = MouseInfo.getPointerInfo()?.location ?: return
        u.ReleaseCapture()
        u.PostMessageW(hwnd, 0x00A1 /* WM_NCLBUTTONDOWN */, com.sun.jna.Pointer(hit.toLong()), com.sun.jna.Pointer(((p.y and 0xFFFF).toLong() shl 16) or (p.x and 0xFFFF).toLong()))
    }
}

/** The AWT window behind the Compose one, for the resize handles. */
val LocalFrameWindow = staticCompositionLocalOf<java.awt.Window?> { null }
