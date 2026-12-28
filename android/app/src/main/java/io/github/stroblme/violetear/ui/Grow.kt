package io.github.stroblme.violetear.ui

import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.pager.PagerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MonotonicFrameClock
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.center
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.toOffset
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.util.lerp
import io.github.stroblme.violetear.Cell
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** How far the back gesture alone takes a photo towards its tile, the rest following once it is let go. */
private const val BACK = 0.3f

/** What a frame counts for at most as a photo opens, three of 60 a second, in nanoseconds. */
private const val LONG = 48_000_000L

/** How much of a photo its tile shows that is rejected or cannot be fetched. */
internal const val DIM = 0.4f

/**
 * A photo growing out of its tile to its place on the screen, and shrinking back into it on Back.
 * The photo's own page draws it all the way, so no picture is handed over, and only layers read how
 * far it is, so no frame of it composes, lays out or draws anything anew. It stands [open] where
 * Android brings the photo open before back.
 */
internal class Grow(open: Boolean = false) {
    private var way by mutableStateOf(Animatable(if (open) 1f else 0f))

    /** How far the photo is, 0 in its tile and 1 in its place on the screen. */
    val part get() = way.value

    /** Where its tile lies on the screen, `null` where none is in sight, so the photo fades. */
    var tile by mutableStateOf<Rect?>(null)
        private set

    /** How much of the photo the tile shows. */
    var shows = 1f
        private set

    /** What the grid knows the tile by. */
    private var key by mutableStateOf<Any?>(null)

    /** Back was asked for, so what lies below the photo is in front again. */
    var closing by mutableStateOf(false)
        private set

    /** Where the grid lies. */
    var area: LayoutCoordinates? = null

    /** The tile known by [key] is empty, as its photo is out of it. */
    fun empties(key: Any) = this.key == key && part > 0f

    /** Begin at the tile [grid] knows by [key], or without one, which [shows] so much of the photo. */
    fun begin(grid: LazyGridState? = null, key: Any? = null, shows: Float = 1f) {
        start()
        aim(grid, key, shows)
    }

    /** Begin in [tile], the picture of a marker on the map, or stand there at once under a panel that slides off. */
    fun begin(tile: Rect?, shows: Float, at: Float = 0f) {
        start(at)
        aim(tile, shows)
    }

    private fun start(at: Float = 0f) {
        way = Animatable(at)
        closing = false
    }

    /** End at that tile. */
    fun aim(grid: LazyGridState?, key: Any?, shows: Float) {
        val corner = area?.takeIf { it.isAttached }?.positionInRoot() ?: Offset.Zero
        aim(grid?.layoutInfo?.visibleItemsInfo?.find { it.key == key }?.let { Rect(it.offset.toOffset(), it.size.toSize()).translate(corner) }, shows)
        this.key = key
    }

    /** End in [tile], which is no tile of a grid. */
    fun aim(tile: Rect?, shows: Float) {
        key = null
        this.shows = shows
        this.tile = tile
    }

    suspend fun open() {
        withContext(Steady(coroutineContext[MonotonicFrameClock]!!)) { way.animateTo(1f, moves()) }
    }

    suspend fun close() {
        closing = true
        way.animateTo(0f, moves())
    }

    /** Go along with a back gesture that is [progress] far, unless Android is to animate nothing. */
    suspend fun follow(progress: Float) {
        if (!coroutineContext.still) way.snapTo(1 - progress * BACK)
    }
}

/**
 * The time of [frames] for a photo that opens while its page is still being made, as after a cold
 * start. A frame that took long holds it up there and is not leapt over.
 */
internal class Steady(private val frames: MonotonicFrameClock) : MonotonicFrameClock {
    private var last: Long? = null
    private var time = 0L

    override suspend fun <R> withFrameNanos(onFrame: (Long) -> R): R = frames.withFrameNanos { now ->
        time += minOf(now - (last ?: now), LONG)
        last = now
        onFrame(time)
    }
}

/** Let the photo of [grow] arrive, and on Back [aim] at its tile and go there before [onClose]. */
@Composable
internal fun GrowBack(grow: Grow, aim: suspend () -> Unit, onClose: () -> Unit) {
    val scope = rememberCoroutineScope()
    LaunchedEffect(grow) { grow.open() }
    PredictiveBackHandler(!grow.closing) { back ->
        try {
            aim()
            back.collect { grow.follow(it.progress) }
            scope.launch {
                grow.close()
                onClose()
            }
        } catch (e: CancellationException) {
            scope.launch { grow.open() }
            throw e
        }
    }
}

/**
 * Wait until a swipe has come to its page. A finger that begins a back gesture may have dragged the
 * page a little before Android took it from the app, and whoever scrolls it meanwhile is cancelled.
 */
internal suspend fun PagerState.rests() {
    while (isScrollInProgress) withFrameNanos {}
}

/** What comes and goes with the photo of [grow]. */
internal fun Modifier.comes(grow: Grow) = graphicsLayer { alpha = grow.part }

/** The black a photo lies on. */
internal fun Modifier.blackens(grow: Grow) = drawBehind { drawRect(Color.Black, alpha = grow.part) }

/** What a photo of [grow] lies over while one is [open], not drawn where it is covered and no concern of a screen reader's. */
internal fun Modifier.below(grow: Grow, open: Boolean): Modifier = when {
    !open -> this
    grow.closing -> graphicsLayer {}
    else -> graphicsLayer { alpha = if (grow.part == 1f) 0f else 1f }.clearAndSetSemantics {}
}

/** The round corners of the tile known by [key], which is empty while its photo is out of it. */
internal fun Modifier.tile(grow: Grow, key: Any, shape: Shape) = graphicsLayer {
    this.shape = shape
    clip = true
    if (grow.empties(key)) alpha = 0f
}

/** Draw a photo as [zoom] says, which takes what [shown] says of the page unzoomed, and as far out of its tile as [grow] says. */
internal fun Modifier.zoomed(zoom: State<Zoom>, grow: Grow, shown: (Size) -> Size) = graphicsLayer {
    val (part, tile) = grow.part to grow.tile
    val lies = shown(size)
    val now = if (part == 1f || tile == null) zoom.value else lerp(covering(tile, lies, size), zoom.value, part)
    scaleX = now.scale
    scaleY = now.scale
    translationX = now.offset.x
    translationY = now.offset.y
    if (part == 1f) return@graphicsLayer
    if (tile == null) {
        alpha = part
        return@graphicsLayer
    }
    alpha = lerp(grow.shows, 1f, part)
    clip = true
    // As the layer has it, before it is moved.
    val cut = lerp(tile, zoom.value.lies(lies, size), part).translate(-size.center - now.offset)
    shape = Cut(Rect(cut.topLeft / now.scale, cut.bottomRight / now.scale).translate(size.center), Corner * (1 - part) / now.scale)
}

private class Cut(private val at: Rect, private val corner: Dp) : Shape {
    override fun createOutline(size: Size, layoutDirection: LayoutDirection, density: Density) =
        Outline.Rounded(RoundRect(at, CornerRadius(with(density) { corner.toPx() })))
}

/** How a photo that takes [shown] of the [page] is zoomed to cover its [tile], the middle of both in one place. */
internal fun covering(tile: Rect, shown: Size, page: Size) =
    Zoom(maxOf(tile.width / shown.width, tile.height / shown.height), tile.center - page.center)

internal fun lerp(from: Zoom, to: Zoom, part: Float) = Zoom(lerp(from.scale, to.scale, part), lerp(from.offset, to.offset, part))

/** Bring the photo [at] its place among those [cells] show wholly into view where it is not, as Back from it does. */
internal suspend fun LazyGridState.show(cells: List<Cell>, at: Int) {
    val cell = cells.indexOf(Cell.Photo(at))
    val shown = layoutInfo.visibleItemsInfo
    // Not laid out yet it is where it was left.
    if (cell < 0 || shown.isEmpty()) return
    val tile = shown.find { it.index == cell } ?: return scrollToItem(cell)
    val past = minOf(tile.offset.y, 0) + maxOf(tile.offset.y + tile.size.height - layoutInfo.viewportEndOffset, 0)
    if (past != 0) scrollBy(past.toFloat())
}
