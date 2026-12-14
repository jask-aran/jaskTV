/*
 * This file is part of OpenTV.
 * Copyright (C) 2026 The OpenTV Contributors
 * Licensed under the GNU General Public License v3.0 or later.
 */
package app.opentv.desktop

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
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
        // Drag strip: the top 34dp, left of the buttons. Moves the window in screen coordinates (as the resize edges
        // do); dragging a maximised window restores it under the pointer first. Double-click maximises.
        Box(Modifier.fillMaxWidth().height(34.dp).padding(end = 138.dp)
            .pointerInput(Unit) { detectTapGestures(onDoubleTap = { toggleMaximised() }) }
            .pointerInput(Unit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    val from = MouseInfo.getPointerInfo()?.location ?: return@awaitEachGesture
                    var origin = window.location
                    var restored = state.placement != WindowPlacement.Maximized
                    while (true) {
                        val event = awaitPointerEvent()
                        if (event.changes.none { it.pressed }) break
                        val now = MouseInfo.getPointerInfo()?.location ?: continue
                        if (!restored) {
                            if (now.distance(from) < 6) continue
                            // Keep the pointer at the same fraction across the restored window's width.
                            val fraction = (from.x - window.x).toDouble() / window.width
                            state.placement = WindowPlacement.Floating
                            origin = java.awt.Point((from.x - fraction * state.size.width.value).toInt(), window.y)
                            restored = true
                        }
                        window.setLocation(origin.x + now.x - from.x, origin.y + now.y - from.y)
                        event.changes.forEach { it.consume() }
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

/** Drags the window's edges (screen coordinates, so the window moving under the pointer doesn't feed back). */
@Composable
private fun Modifier.resizer(left: Boolean = false, top: Boolean = false, right: Boolean = false, bottom: Boolean = false, cursor: Int): Modifier {
    val window = (LocalFrameWindow.current ?: return this)
    return pointerHoverIcon(PointerIcon(Cursor(cursor))).pointerInput(Unit) {
        var start = window.bounds
        var from = MouseInfo.getPointerInfo().location
        detectDragGestures(onDragStart = { start = window.bounds; from = MouseInfo.getPointerInfo().location }) { change, _ ->
            change.consume()
            val now = MouseInfo.getPointerInfo()?.location ?: return@detectDragGestures
            val (dx, dy) = now.x - from.x to now.y - from.y
            val (minW, minH) = 960 to 600
            var (x, y, w, h) = listOf(start.x, start.y, start.width, start.height)
            if (right) w = maxOf(minW, start.width + dx)
            if (bottom) h = maxOf(minH, start.height + dy)
            if (left) { w = maxOf(minW, start.width - dx); x = start.x + start.width - w }
            if (top) { h = maxOf(minH, start.height - dy); y = start.y + start.height - h }
            window.setBounds(x, y, w, h)
        }
    }
}

/** The AWT window behind the Compose one, for the resize handles. */
val LocalFrameWindow = staticCompositionLocalOf<java.awt.Window?> { null }
