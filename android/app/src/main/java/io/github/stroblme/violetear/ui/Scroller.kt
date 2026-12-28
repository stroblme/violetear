package io.github.stroblme.violetear.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import io.github.stroblme.violetear.Cell
import io.github.stroblme.violetear.closest
import java.time.format.FormatStyle
import kotlin.math.roundToInt
import kotlinx.coroutines.delay

/** The thumb's height, and how far from the edge a finger finds it. */
private val Thumb = 48.dp

/** How long the thumb stays once the grid rests. */
private const val RESTS = 1_200L

/**
 * The thumb at the right edge of [grid], there while it scrolls and a moment longer. A drag takes
 * it through all [cells] with the day it is at beside it, but for the closest matches. They start at [tops], and
 * [height] of them show above the [foot] the pill takes.
 */
@Composable
internal fun BoxScope.Scroller(cells: List<Cell>, grid: LazyGridState, tops: IntArray, height: Int, foot: Int) {
    val track = height - foot - with(LocalDensity.current) { Thumb.roundToPx() }
    val far = tops.last() - (height - foot)
    if (track <= 0 || far <= 0) return
    // Where a finger holds the thumb, `null` while the grid says where it is.
    var held by remember(grid) { mutableStateOf<Float?>(null) }
    val now by rememberUpdatedState {
        held ?: (grid.top(tops).toFloat() / far * track).coerceIn(0f, track.toFloat())
    }
    var shown by remember { mutableStateOf(false) }
    val moves = grid.isScrollInProgress || held != null
    LaunchedEffect(moves) {
        if (!moves) delay(RESTS)
        shown = moves
    }
    val drag = rememberDraggableState { by ->
        val to = (now() + by).coerceIn(0f, track.toFloat())
        held = to
        val top = (to / track * far).roundToInt()
        val cell = tops.at(top)
        grid.requestScrollToItem(cell, top - tops[cell])
    }
    AnimatedVisibility(
        shown,
        Modifier.align(Alignment.TopEnd).offset { IntOffset(0, now().roundToInt()) },
        enter = fadeIn(),
        exit = fadeOut(),
    ) {
        Box(
            // The edge is the back gesture's too, which leaves it to the thumb while one shows.
            Modifier.size(Thumb).systemGestureExclusion().draggable(
                drag,
                Orientation.Vertical,
                startDragImmediately = true,
                onDragStarted = { held = now() },
                onDragStopped = { held = null },
            ),
            contentAlignment = Alignment.CenterEnd,
        ) {
            Surface(
                color = MaterialTheme.colorScheme.primary,
                shape = MaterialTheme.shapes.extraSmall,
                shadowElevation = 2.dp,
                modifier = Modifier.padding(end = 4.dp).size(8.dp, Thumb),
            ) {}
            val seen by animateFloatAsState(if (held != null) 1f else 0f, moves())
            if (seen > 0f && !cells.closest) {
                val day by remember(cells, tops) { derivedStateOf { cells.day(tops.at((now() / track * far).roundToInt())) } }
                Text(
                    title(day, FormatStyle.MEDIUM),
                    style = MaterialTheme.typography.titleMedium,
                    color = MaterialTheme.colorScheme.onPrimary,
                    maxLines = 1,
                    modifier = Modifier
                        .wrapContentWidth(Alignment.End, unbounded = true)
                        .padding(end = 56.dp)
                        .graphicsLayer { alpha = seen }
                        .background(MaterialTheme.colorScheme.primary, MaterialTheme.shapes.extraLarge)
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                )
            }
        }
    }
}

/** The capture day the cell [at] is under. */
internal fun List<Cell>.day(at: Int): String? = (at downTo 0).firstNotNullOf { this[it] as? Cell.Day }.day

/** What can be selected of the day whose header is the cell [at], every photo's key being among [keys] where it can be. */
internal fun <K : Any> List<Cell>.under(at: Int, keys: List<K?>): List<K> =
    subList(at + 1, size).takeWhile { it is Cell.Photo }.mapNotNull { keys[(it as Cell.Photo).at] }

/**
 * How far down each of [cells] starts in a grid of [columns], a day's header [header] high, a row
 * of tiles [row] and [gap] between them, and as the last one how far down the grid ends.
 */
internal fun tops(cells: List<Cell>, columns: Int, header: Int, row: Int, gap: Int): IntArray {
    val tops = IntArray(cells.size + 1)
    var y = 0
    var column = 0
    cells.forEachIndexed { i, cell ->
        val day = cell is Cell.Day
        if (column == columns || day && column > 0) {
            y += row + gap
            column = 0
        }
        tops[i] = y
        if (day) y += header + gap else column++
    }
    tops[cells.size] = y + if (column > 0) row else 0
    return tops
}

/** The first cell of the row [y] lies in, these being the grid's [tops]. */
internal fun IntArray.at(y: Int): Int {
    // The last number is the grid's end and no cell's top.
    val found = binarySearch(y, 0, lastIndex)
    var at = if (found >= 0) found else (-found - 2).coerceAtLeast(0)
    while (at > 0 && this[at - 1] == this[at]) at--
    return at
}
