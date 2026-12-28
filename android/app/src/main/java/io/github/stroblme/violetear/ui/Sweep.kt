package io.github.stroblme.violetear.ui

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.dp
import io.github.stroblme.violetear.Cell
import kotlinx.coroutines.flow.collectLatest

/** How near the top and the foot of a grid a finger has it scroll on, and how far in a second at most. */
private val Edge = 72.dp
private val Fastest = 1_200.dp

/**
 * Selects by a finger that rests on a tile and goes on without lifting, every photo of the grid from
 * there to the one it is at, and lets go of them again as it comes back. Near its top and its foot
 * the grid scrolls on by itself.
 */
internal class Sweep<K : Any>(private val grid: LazyGridState) {
    /** The grid as it was composed last, each photo's key where it can be selected. */
    var cells = emptyList<Cell>()
    var keys = emptyList<K?>()
    var selected = emptySet<K>()
    var onSelect: (Set<K>) -> Unit = {}

    /** The photo the finger rested on, `null` while none does, and what was selected before. */
    private var from: K? = null
    private var before = emptySet<K>()

    /** Where the finger is, and the photo it reached. */
    private var finger = Offset.Zero
    private var reached = -1

    /** How fast the grid scrolls on, in pixels a second. */
    private var speed by mutableFloatStateOf(0f)

    /** Select the photo known by [key], which a finger rests on. */
    fun rest(key: K) {
        from = key
        before = selected
        reached = keys.indexOf(key)
        onSelect(selected + key)
    }

    private fun reach() {
        val key = from ?: return
        val tiles = grid.layoutInfo.visibleItemsInfo.mapNotNull { item ->
            (cells.getOrNull(item.index) as? Cell.Photo)?.let { it.at to IntRect(item.offset, item.size) }
        }
        val to = reached(tiles, finger, keys.indexOf(key))
        if (to == reached) return
        reached = to
        onSelect(swept(before, keys, key, to))
    }

    /** Follow the finger, before the tile and the grid see it. */
    suspend fun PointerInputScope.follow() = awaitEachGesture {
        var rests = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial).position
        // A screen reader may have selected one without a finger.
        from = null
        var moves = false
        val foot = grid.layoutInfo.run { viewportEndOffset - afterContentPadding } - Edge.toPx()
        var (up, down) = Edge.toPx() to foot
        try {
            do {
                // A second finger pinches.
                val change = awaitPointerEvent(PointerEventPass.Initial).changes.singleOrNull() ?: break
                finger = change.position
                if (from == null) {
                    rests = finger
                    continue
                }
                change.consume()
                val slop = viewConfiguration.touchSlop
                if (!moves) {
                    if ((finger - rests).getDistance() < slop) continue
                    moves = true
                    // One that rested near an edge scrolls only as it goes on towards it.
                    up = minOf(up, rests.y - slop)
                    down = maxOf(down, rests.y + slop)
                }
                if (finger.y > Edge.toPx()) up = Edge.toPx()
                if (finger.y < foot) down = foot
                val past = minOf(finger.y - up, 0f) + maxOf(finger.y - down, 0f)
                speed = (past / Edge.toPx()).coerceIn(-1f, 1f) * Fastest.toPx()
                reach()
            } while (change.pressed)
        } finally {
            from = null
            speed = 0f
        }
    }

    /** Scroll on while the finger is near an edge, for as long as this runs. */
    suspend fun scroll() = snapshotFlow { speed != 0f }.collectLatest { on ->
        var last = 0L
        while (on) {
            withFrameNanos { now ->
                if (last != 0L) grid.dispatchRawDelta(speed * (now - last) / 1e9f)
                last = now
                reach()
            }
        }
    }
}

/**
 * The [Sweep] over [grid], whose [cells] show [photos], each known by its [key] where it can be
 * selected, and what follows its finger, for the grid.
 */
@Composable
internal fun <T, K : Any> rememberSweep(
    grid: LazyGridState,
    cells: List<Cell>,
    photos: List<T>,
    selected: Set<K>,
    onSelect: (Set<K>) -> Unit,
    key: (T) -> K?,
): Pair<Sweep<K>, Modifier> {
    val sweep = remember(grid) { Sweep<K>(grid) }
    sweep.cells = cells
    sweep.keys = remember(photos) { photos.map(key) }
    sweep.selected = selected
    sweep.onSelect = onSelect
    LaunchedEffect(sweep) { sweep.scroll() }
    return sweep to Modifier.pointerInput(sweep) { with(sweep) { follow() } }
}

/** What is selected as a finger that rested on the photo known by [from] is at the one at [to] of [keys], [before] being selected already. */
internal fun <K : Any> swept(before: Set<K>, keys: List<K?>, from: K, to: Int): Set<K> {
    val at = keys.indexOf(from)
    if (at < 0) return before
    return before + keys.subList(minOf(at, to), maxOf(at, to) + 1).filterNotNull()
}

/**
 * The photo a finger [at] its place has reached that rested on the one at [from], of the [tiles] in
 * sight. Beside a day's last tile or on a header it is the nearest on the way back.
 */
internal fun reached(tiles: List<Pair<Int, IntRect>>, at: Offset, from: Int): Int {
    val last = tiles.lastOrNull { (_, tile) -> tile.bottom <= at.y || tile.top <= at.y && tile.left <= at.x }
    val first = tiles.firstOrNull { (_, tile) -> tile.top > at.y || tile.bottom > at.y && tile.right > at.x }
    return last?.first?.takeIf { it >= from } ?: first?.first?.takeIf { it <= from } ?: from
}
