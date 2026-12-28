package io.github.stroblme.violetear.ui

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.animation.core.animate
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.platform.LocalContext
import kotlin.math.roundToInt
import kotlin.math.sqrt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

private val Counts = 2..5

/** How far the fingers close before the grid takes another column, more than two that land shake. */
private const val SLACK = 0.97f

/** How far a pinch goes for a column more or fewer where Android is to animate nothing. */
private const val STEP = 1.3f

/**
 * How many tiles a grid has in a row, as a pinch leaves them under [key] on this phone and [first]
 * until then. The tiles follow the fingers. The grid is drawn larger than it is until they are as
 * large as with a column fewer, and takes one more as soon as they get smaller, so it always fills
 * the screen.
 */
internal class Columns(private val prefs: SharedPreferences, private val key: String, first: Int, private val scope: CoroutineScope) {
    var count by mutableIntStateOf(prefs.getInt(key, first).coerceIn(Counts))
        private set

    /** How many tiles of a [count] a row takes, more on a wide screen. */
    var across: (count: Int) -> Int = { it }

    /** What the grid does as a row goes from so many tiles to so many, with the fingers [at] their place. */
    var onStep: (from: Int, to: Int, at: Offset) -> Unit = { _, _, _ -> }

    /** How much larger the grid is drawn than it is, about [middle]. */
    private var scale by mutableFloatStateOf(1f)
    private var middle = Offset.Zero
    private var settles: Job? = null

    private fun wider(count: Int) = if (count == Counts.first) 1f else across(count).toFloat() / across(count - 1)

    private fun step(to: Int) {
        val from = count
        count = to
        if (to != from) onStep(across(from), across(to), middle)
    }

    private fun by(zoom: Float) {
        if (scope.coroutineContext.still) {
            scale *= zoom
            if (scale in 1 / STEP..STEP) return
            step((if (scale > 1) count - 1 else count + 1).coerceIn(Counts))
            scale = 1f
            return
        }
        val (to, scaled) = pinched(count, scale * zoom, ::wider)
        step(to)
        scale = scaled
    }

    /** Go on to the number of columns that is nearer. */
    private fun settle() {
        if (scope.coroutineContext.still) scale = 1f
        val wider = wider(count)
        val on = scale > sqrt(wider)
        prefs.edit().putInt(key, if (on) count - 1 else count).apply()
        settles = scope.launch {
            animate(scale, if (on) wider else 1f, animationSpec = moves()) { now, _ -> scale = now }
            if (on) step(count - 1)
            scale = 1f
        }
    }

    /** Follow a pinch, before the grid sees it, so that it scrolls nothing. */
    suspend fun PointerInputScope.follow() = awaitEachGesture {
        awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
        var pinches = false
        do {
            val event = awaitPointerEvent(PointerEventPass.Initial)
            val fingers = event.changes.filter { it.pressed }
            if (fingers.size > 1) {
                if (!pinches) settles?.cancel()
                if (!pinches && scale == 1f) middle = fingers.fold(Offset.Zero) { sum, finger -> sum + finger.position } / fingers.size.toFloat()
                pinches = true
                by(event.calculateZoom())
                event.changes.forEach { it.consume() }
            } else if (pinches) {
                pinches = false
                settle()
            }
        } while (fingers.isNotEmpty())
    }

    /** Draw the grid as large as the fingers have it. */
    fun Modifier.scaled() = graphicsLayer {
        val drawn = if (scope.coroutineContext.still) 1f else maxOf(1f, scale)
        scaleX = drawn
        scaleY = drawn
        transformOrigin = TransformOrigin(middle.x / size.width, middle.y / size.height)
    }
}

@Composable
internal fun rememberColumns(key: String, first: Int, across: (Int) -> Int = { it }): Columns {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    return remember { Columns(context.getSharedPreferences("grid", Context.MODE_PRIVATE), key, first, scope) }.also { it.across = across }
}

/**
 * The columns and how much larger they are drawn once a pinch has [count] of them [scale] times as
 * large, [wider] saying how much wider a tile is with one column fewer.
 */
internal fun pinched(count: Int, scale: Float, wider: (count: Int) -> Float): Pair<Int, Float> {
    val (to, scaled) = when {
        count > Counts.first && scale >= wider(count) -> count - 1 to scale / wider(count)
        count < Counts.last && scale < SLACK -> count + 1 to scale * wider(count + 1)
        else -> count to scale
    }
    // The last of them do not get larger or smaller.
    return to to scaled.coerceIn(if (to == Counts.last) 1f else SLACK, wider(to))
}

/**
 * How far down a grid is that starts its cells at [to], for what lay [below] its top in [column] to
 * lie there still, which was [top] down while it started them at [from].
 */
internal fun kept(from: IntArray, to: IntArray, top: Int, below: Int, column: Int): Int {
    val row = from.at(top + below)
    val cell = (row..minOf(row + column, from.lastIndex - 1)).last { from[it] == from[row] }
    fun IntArray.height() = first(cell) - this[cell]
    val part = ((top + below - from[cell]).toFloat() / from.height()).coerceIn(0f, 1f)
    return (to[cell] + part * to.height() - below).roundToInt().coerceAtLeast(0)
}

/** Where the row after the one of this [cell] starts. */
private fun IntArray.first(cell: Int) = this[(cell + 1..lastIndex).first { this[it] > this[cell] }]
