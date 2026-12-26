package io.github.stroblme.colibri.ui

import android.content.Context
import android.graphics.Bitmap
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsIgnoringVisibility
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.lazy.layout.LazyLayoutCacheWindow
import androidx.compose.foundation.selection.triStateToggleable
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TriStateCheckbox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.toRect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.inset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.Cell
import io.github.stroblme.colibri.LibraryState
import io.github.stroblme.colibri.Pictures
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.ffi.Flag
import io.github.stroblme.colibri.ffi.Mark
import io.github.stroblme.colibri.ffi.PhotoRow
import java.io.File
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlin.math.roundToInt

/** Tiles in a row, as a pinch leaves them on this phone. */
private const val COLUMNS = 3
private val Columns = 2..5
private const val KEY = "columns"

/** How far the grid goes the other way before it counts as turned, more than a resting finger shakes. */
private val Slop = 16.dp

/** The rows made before they are in view, while a frame has time left, which a fling then finds ready. */
internal val Ahead = LazyLayoutCacheWindow(aheadFraction = 0.5f, behindFraction = 0.25f, isNonScrollCachingEnabled = false)

/** How round a tile's corners are, the theme's `extraSmall` (user decision 2026-12-25). */
internal val Corner = 8.dp

/** The gap between two tiles. */
internal val Gap = 2.dp

/**
 * [state]'s photos under their capture days, scrolled as [grid] says and [way] learns. A tap opens
 * one, which [grow] takes out of its tile, or selects it while any is [selected], which a long press
 * starts, and a finger that goes on from there selects the photos it passes.
 */
@Composable
internal fun Grid(
    state: LibraryState,
    grid: LazyGridState,
    way: Way,
    grow: Grow,
    pictures: Pictures,
    selected: Set<String>,
    onOpen: (String) -> Unit,
    onSelect: (Set<String>) -> Unit,
) {
    val (columns, pinch) = rememberColumns(KEY, COLUMNS)
    KeepPlace(state, grid)
    Days(state.cells, state.photos, { it.rel }, grid, grow, columns, pinch, BarRoom, selected, onSelect, way = way) { photo, edge, rest ->
        Tile(
            photo,
            state.root.orEmpty(),
            edge,
            grow,
            pictures,
            photo.rel in selected,
            onTap = {
                when {
                    selected.isEmpty() -> {
                        grow.begin(grid, photo.rel, shows(photo))
                        onOpen(photo.rel)
                    }
                    photo.rel in selected -> onSelect(selected - photo.rel)
                    else -> onSelect(selected + photo.rel)
                }
            },
            onHold = rest,
        )
    }
}

/**
 * [photos], each known by its [id], under their days as [cells] has them, [columns] to a row, with
 * [room] below them for what floats there, a [scroller][Scroller] beside them and [tail] after them.
 * While any is [selected], a check on each day selects those of it that it [selects] or lets go of
 * them. A [tile] is told its edge in pixels and what to call as a finger rests on it.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun <T, K : Any> Days(
    cells: List<Cell>,
    photos: List<T>,
    id: (T) -> K,
    grid: LazyGridState,
    grow: Grow,
    columns: Int,
    pinch: Modifier,
    room: Dp,
    selected: Set<K>,
    onSelect: (Set<K>) -> Unit,
    selects: (T) -> Boolean = { true },
    way: Way? = null,
    tail: LazyGridScope.() -> Unit = {},
    tile: @Composable (photo: T, edge: Int, rest: () -> Unit) -> Unit,
) {
    val (sweep, follow) = rememberSweep(grid, cells, photos, selected, onSelect) { photo -> id(photo).takeIf { selects(photo) } }
    BoxWithConstraints(Modifier.fillMaxSize().onPlaced { grow.area = it }.then(pinch)) {
        val edge = constraints.maxWidth / columns
        val foot = WindowInsets.navigationBarsIgnoringVisibility.asPaddingValues().calculateBottomPadding() + room
        val (header, gap) = with(LocalDensity.current) { MaterialTheme.typography.labelMedium.lineHeight.roundToPx() + 32.dp.roundToPx() to Gap.roundToPx() }
        val tops = remember(cells, columns, constraints.maxWidth, header) {
            // The grid gives what a row's width leaves over to its first tiles, so its height is rounded up.
            tops(cells, columns, header, (constraints.maxWidth - gap * (columns - 1) + columns - 1) / columns, gap)
        }
        val slop = with(LocalDensity.current) { Slop.roundToPx() }
        LaunchedEffect(way, tops) {
            // Another list or other columns move the grid without a scroll.
            way?.from(grid.top(tops))
            snapshotFlow { grid.top(tops) }.collect { way?.to(it, slop) }
        }
        LazyVerticalGrid(
            columns = GridCells.Fixed(columns),
            modifier = follow,
            state = grid,
            contentPadding = PaddingValues(bottom = foot),
            cacheWindow = Ahead,
            horizontalArrangement = Arrangement.spacedBy(Gap),
            verticalArrangement = Arrangement.spacedBy(Gap),
        ) {
            itemsIndexed(
                cells,
                key = { _, cell -> cell.key(photos, id) },
                span = { _, cell -> GridItemSpan(if (cell is Cell.Day) maxLineSpan else 1) },
                contentType = { _, cell -> cell is Cell.Day },
            ) { at, cell ->
                when (cell) {
                    is Cell.Day -> Box(Modifier.height(with(LocalDensity.current) { header.toDp() }), contentAlignment = Alignment.BottomStart) {
                        Caption(title(cell.day), Modifier.padding(start = Gutter, end = 48.dp, bottom = 8.dp), maxLines = 1)
                        if (selected.isNotEmpty()) DayCheck(cell.day, cells.under(at, sweep.keys), selected, onSelect)
                    }
                    is Cell.Photo -> photos[cell.at].let { photo -> tile(photo, edge) { sweep.rest(id(photo)) } }
                }
            }
            tail()
        }
        Scroller(cells, grid, tops, constraints.maxHeight, with(LocalDensity.current) { foot.roundToPx() })
    }
}

/** The check that selects a [day]'s photos, known by [keys], or lets go of them where all are [selected]. */
@Composable
private fun <K : Any> BoxScope.DayCheck(day: String?, keys: List<K>, selected: Set<K>, onSelect: (Set<K>) -> Unit) {
    if (keys.isEmpty()) return
    val count = keys.count { it in selected }
    val state = if (count == keys.size) ToggleableState.On else if (count > 0) ToggleableState.Indeterminate else ToggleableState.Off
    Box(
        Modifier.align(Alignment.BottomEnd)
            .size(48.dp)
            .clip(MaterialTheme.shapes.small)
            .triStateToggleable(state, role = Role.Checkbox) { onSelect(if (state == ToggleableState.On) selected - keys.toSet() else selected + keys) }
            .semantics { contentDescription = title(day) },
        contentAlignment = Alignment.BottomCenter,
    ) {
        // On a line with the day.
        TriStateCheckbox(state, onClick = null, Modifier.padding(bottom = 4.dp))
    }
}

/** How many tiles a row has, as a pinch leaves them under [key] on this phone and [first] until then, and that pinch on a grid. */
@Composable
internal fun rememberColumns(key: String, first: Int): Pair<Int, Modifier> {
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences("grid", Context.MODE_PRIVATE) }
    var columns by remember { mutableIntStateOf(prefs.getInt(key, first).coerceIn(Columns)) }
    return columns to Modifier.pointerInput(Unit) {
        pinched { step ->
            columns = (columns + step).coerceIn(Columns)
            prefs.edit().putInt(key, columns).apply()
        }
    }
}

/** Which way the grid went last, whether a finger, a fling or the scroller's thumb took it there. */
class Way {
    /** It went down, and has neither turned back since nor reached its top, where a grid that does not scroll always is. */
    var down by mutableStateOf(false)
        private set

    /** As far as it went this way. */
    private var turn = 0

    fun from(top: Int) {
        turn = top
    }

    /** The grid is at [top] now, and turned once that is more than [slop] back from where it was. */
    fun to(top: Int, slop: Int) {
        turn = if (down) maxOf(turn, top) else minOf(turn, top)
        if (top == 0 || (if (down) turn - top else top - turn) > slop) {
            down = top > turn
            turn = top
        }
    }
}

/** How far down the grid is, its cells starting at [tops]. */
internal fun LazyGridState.top(tops: IntArray): Int =
    tops[firstVisibleItemIndex.coerceAtMost(tops.lastIndex)] + firstVisibleItemScrollOffset

/** What the grid tells one place from another by, whatever else the list holds. */
private fun <T> Cell.key(photos: List<T>, id: (T) -> Any): Any = when (this) {
    is Cell.Day -> "day $day"
    is Cell.Photo -> id(photos[at])
}

/** How much of [photo] its tile shows. */
internal fun shows(photo: PhotoRow): Float = if (photo.flag == Flag.REJECT) DIM else 1f

/**
 * Keep the first photo in view where it is as the list changes around it, however many land above
 * it, where the grid's own search for its key looks only at the places near by. A grid at its very
 * top stays there, so what is newest shows as it lands.
 */
@Composable
private fun KeepPlace(state: LibraryState, grid: LazyGridState) {
    val before = remember(grid) { arrayOf(state) }
    val old = before[0]
    if (old.cells === state.cells) return
    before[0] = state
    Snapshot.withoutReadObservation {
        val at = grid.firstVisibleItemIndex
        val offset = grid.firstVisibleItemScrollOffset
        if (at == 0 && offset == 0) return@withoutReadObservation grid.requestScrollToItem(0)
        moved(old, state, at)?.let { grid.requestScrollToItem(it, offset) }
    }
}

/** Where the cell [at] of [old] is in [now], the next photo there still is standing for a header or a photo gone. */
internal fun moved(old: LibraryState, now: LibraryState, at: Int): Int? {
    val cells = HashMap<Any, Int>(now.cells.size)
    now.cells.forEachIndexed { i, cell -> cells[cell.key(now.photos, PhotoRow::rel)] = i }
    return (at until old.cells.size).firstNotNullOfOrNull { cells[old.cells[it].key(old.photos, PhotoRow::rel)] }
}

/** One photo's tile, its picture cropped to a square under what is set on it. */
@Composable
private fun Tile(
    photo: PhotoRow,
    root: String,
    edge: Int,
    grow: Grow,
    pictures: Pictures,
    selected: Boolean,
    onTap: () -> Unit,
    onHold: () -> Unit,
) {
    val key = "${photo.rel} ${photo.stamp}"
    // A smaller picture, kept from more columns, stands in until the sharper one is made, and a
    // tile that leaves the screen takes its wish with it. Only the drawing reads it, so one that
    // lands composes and lays out nothing.
    val picture = produceState(pictures.kept(key), key, edge) {
        val kept = pictures.kept(key)
        value = kept
        if (kept == null || minOf(kept.width, kept.height) < edge * 0.8f) pictures.tile(key, File(root, photo.rel), edge)?.let { value = it }
    }
    val name = photo.rel.substringAfterLast('/')
    Box(
        Modifier
            .aspectRatio(1f)
            .tile(grow, photo.rel, MaterialTheme.shapes.extraSmall)
            .background(if (selected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outlineVariant)
            .drawBehind {
                // One selected lies inset on the accent, which shows whatever its colours are.
                picture.value?.let { cropped(it, selected, shows(photo)) }
            }
            .combinedClickable(onLongClick = onHold, onLongClickLabel = "Select", onClick = onTap)
            .semantics {
                contentDescription = listOfNotNull(name, *said(photo).toTypedArray()).joinToString()
                this.selected = selected
            },
    ) {
        val set = badge(photo)
        if (set.isNotEmpty()) Badge(set, Modifier.align(Alignment.BottomStart))
        when (photo.mark) {
            Mark.RAW -> Badge("RAW", Modifier.align(Alignment.TopEnd))
            Mark.VIDEO -> Icon(
                painterResource(R.drawable.ic_play),
                contentDescription = null,
                tint = Color.White,
                modifier = Modifier.align(Alignment.TopEnd).padding(4.dp).background(Veil, MaterialTheme.shapes.extraSmall).size(20.dp),
            )
            null -> {}
        }
    }
}

/** Draw the middle of [picture] over a square tile, one [selected] inset and as round as the tile itself. */
internal fun DrawScope.cropped(picture: Bitmap, selected: Boolean, alpha: Float) {
    val side = minOf(picture.width, picture.height)
    fun DrawScope.draw() = drawImage(
        picture.asImageBitmap(),
        srcOffset = IntOffset((picture.width - side) / 2, (picture.height - side) / 2),
        srcSize = IntSize(side, side),
        dstSize = IntSize(size.width.roundToInt(), size.height.roundToInt()),
        alpha = alpha,
    )
    if (!selected) return draw()
    inset(8.dp.toPx()) {
        clipPath(Path().apply { addRoundRect(RoundRect(size.toRect(), CornerRadius(Corner.toPx()))) }) { draw() }
    }
}

/** What reads over any photo, white on a veil of black. */
internal val Veil = Color.Black.copy(alpha = 0.55f)

@Composable
internal fun Badge(text: String, modifier: Modifier) = Text(
    text,
    color = Color.White,
    style = MaterialTheme.typography.labelSmall,
    modifier = modifier.padding(4.dp).background(Veil, MaterialTheme.shapes.extraSmall).padding(horizontal = 6.dp, vertical = 2.dp),
)

/** The stars and the flag of [photo] as its tile shows them, empty where neither is set. */
internal fun badge(photo: PhotoRow): String = listOfNotNull(
    "★".repeat(photo.stars.toInt()).ifEmpty { null },
    when (photo.flag) {
        Flag.PICK -> "✓"
        Flag.REJECT -> "✕"
        Flag.NONE -> null
    },
).joinToString(" ")

/** The same in words. */
internal fun said(photo: PhotoRow): List<String> = listOfNotNull(
    photo.stars.toInt().takeIf { it > 0 }?.let { if (it == 1) "1 star" else "$it stars" },
    "picked".takeIf { photo.flag == Flag.PICK },
    "rejected".takeIf { photo.flag == Flag.REJECT },
    "RAW".takeIf { photo.mark == Mark.RAW },
    "video".takeIf { photo.mark == Mark.VIDEO },
)

/** Report each step of a pinch, one column fewer as the fingers part and one more as they close. */
private suspend fun androidx.compose.ui.input.pointer.PointerInputScope.pinched(onStep: (Int) -> Unit) = awaitEachGesture {
    awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
    var zoom = 1f
    do {
        // Before the grid sees it, so a pinch scrolls nothing.
        val event = awaitPointerEvent(PointerEventPass.Initial)
        if (event.changes.size < 2) continue
        zoom *= event.calculateZoom()
        if (zoom > STEP || zoom < 1 / STEP) {
            onStep(if (zoom > 1) -1 else 1)
            zoom = 1f
        }
        event.changes.forEach { it.consume() }
    } while (event.changes.any { it.pressed })
}

/** How far a pinch goes for a column more or fewer. */
private const val STEP = 1.3f

/** A capture day as the phone's locale writes a date in [style], or what stands for none. */
fun title(day: String?, style: FormatStyle = FormatStyle.FULL): String =
    day?.let { LocalDate.parse(it).format(DateTimeFormatter.ofLocalizedDate(style)) } ?: "No capture date"
