package io.github.stroblme.violetear.ui

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.util.LruCache
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.toArgb
import io.github.stroblme.violetear.ffi.MapView
import io.github.stroblme.violetear.ffi.worldShapes
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

/** How wide the world is at zoom 0, in world points, each a dp there. */
internal const val WIDE = 256.0

/** How far a zoom goes in, as on the desktop. */
internal const val DEEPEST = 18.0

/** How many pixels a world point takes on a screen of this [density]. */
internal fun MapView.scale(density: Float): Double = density * 2.0.pow(zoom)

/**
 * Zoomed [by] so many levels about [at], a place from the middle of the screen, and moved by [pan],
 * never out past [least] nor beyond a pole, on a [screen] of this [density].
 */
internal fun MapView.by(by: Double, at: Offset, pan: Offset, screen: Size, density: Float, least: Double): MapView {
    val to = copy(zoom = (zoom + by).coerceIn(least, DEEPEST))
    val (before, after) = scale(density) to to.scale(density)
    val room = minOf(screen.height / 2 / after, WIDE / 2)
    return to.copy(
        x = (x + at.x / before - (at.x + pan.x) / after).mod(WIDE),
        y = (y + at.y / before - (at.y + pan.y) / after).coerceIn(room, WIDE - room),
    )
}

/** Where the world point ([x], [y]) lies from the middle of the screen, on the copy of the world nearest it. */
internal fun MapView.lies(x: Double, y: Double, density: Float): Offset = scale(density).let { scale ->
    Offset((Math.IEEEremainder(x - this.x, WIDE) * scale).toFloat(), ((y - this.y) * scale).toFloat())
}

/** A square of the world at a whole [zoom], so many across and down. */
internal data class Tile(val zoom: Int, val x: Int, val y: Int)

/**
 * The world's picture in the desktop's style (`apps/gtk/src/map/tiles.rs`), [page] and [ink] being
 * the theme's. Each tile is painted once into a bitmap [edge] pixels wide, a zoom level's 256 dp, and
 * a frame draws those, a part of a tile less deep standing in for one that is not painted yet.
 */
internal class World(private val page: Color, private val ink: Color, private val density: Float, dark: Boolean) {
    private val edge = (WIDE * density).roundToInt()
    private val land = if (dark) mix(0.10f) else page.toArgb()
    private val water = if (dark) page.toArgb() else mix(0.12f)
    private val towns = mix(if (dark) 0.16f else 0.05f)
    private val borders = mix(0.45f)

    private fun mix(part: Float) = ink.copy(alpha = part).compositeOver(page).toArgb()

    private val painted = LruCache<Tile, Bitmap>(1)

    /** The whole world, which is there for all that is not. */
    private var whole: Bitmap? = null

    /** Counts the tiles painted, so each is drawn as it comes. */
    private var landed by mutableIntStateOf(0)

    /** Paint those of [tiles] that are not yet, four at a time in their order, until this is cancelled. */
    suspend fun paint(tiles: List<Tile>) = coroutineScope {
        // Those a screen wants and half as many of where it was.
        painted.resize(maxOf(painted.maxSize(), tiles.size * 3 / 2))
        if (whole == null) launch(painting) {
            whole = painted(Tile(0, 0, 0))
            landed++
        }
        for (tile in tiles) if (painted[tile] == null) launch(painting) {
            painted.put(tile, painted(tile))
            landed++
        }
    }

    /** Let go of the pictures, since Compose may hold on to a map that is closed. */
    fun clear() {
        painted.evictAll()
        whole = null
    }

    private fun painted(tile: Tile): Bitmap {
        val shapes = worldShapes(tile.zoom.toUInt(), tile.x.toUInt(), tile.y.toUInt(), edge.toUInt())
        val bitmap = Bitmap.createBitmap(edge, edge, Bitmap.Config.ARGB_8888)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        val canvas = Canvas(bitmap)
        canvas.drawColor(land)
        canvas.drawPath(path(shapes.towns), paint.apply { color = towns })
        canvas.drawPath(path(shapes.water), paint.apply { color = water })
        paint.style = Paint.Style.STROKE
        paint.strokeCap = Paint.Cap.ROUND
        paint.strokeJoin = Paint.Join.ROUND
        paint.strokeWidth = density * between(tile.zoom, 4 to 0.6f, 8 to 1.4f, 12 to 2.2f)
        canvas.drawPath(path(shapes.rivers), paint)
        paint.strokeWidth = density * between(tile.zoom, 1 to 0.5f, 6 to 1.2f, 12 to 2f)
        canvas.drawPath(path(shapes.borders), paint.apply { color = borders })
        // In the memory it is drawn from, so no frame waits for its upload.
        return bitmap.copy(Bitmap.Config.HARDWARE, false)?.also { bitmap.recycle() } ?: bitmap
    }

    /** The lines the core writes, each how many points it has and then those. */
    private fun path(lines: ByteArray) = Path().apply {
        val floats = ByteBuffer.wrap(lines).order(ByteOrder.nativeOrder()).asFloatBuffer()
        while (floats.hasRemaining()) {
            repeat(floats.get().toInt()) { if (it == 0) moveTo(floats.get(), floats.get()) else lineTo(floats.get(), floats.get()) }
        }
    }

    /** The tiles a [screen] shows of [view] and [beyond] it, as a part of one, those in its middle first. */
    fun tiles(view: MapView, screen: Size, beyond: Float): List<Tile> {
        val (zoom, across, down) = lie(view, screen, beyond)
        val middle = Offset((across.first + across.last) / 2f, (down.first + down.last) / 2f)
        return down.flatMap { y -> across.map { it to y } }
            .sortedBy { (x, y) -> (Offset(x.toFloat(), y.toFloat()) - middle).getDistanceSquared() }
            .map { (x, y) -> Tile(zoom, x.mod(1 shl zoom), y) }
            .distinct()
    }

    /** The zoom level nearest [view]'s and which of its tiles, counted on past the world's edges, lie on the [screen]. */
    private fun lie(view: MapView, screen: Size, beyond: Float): Triple<Int, IntRange, IntRange> {
        val zoom = view.zoom.roundToInt()
        val side = edge * 2.0.pow(view.zoom - zoom)
        fun range(at: Double, on: Float) = (at / WIDE * (1 shl zoom)).let {
            floor(it - on / 2 / side - beyond).toInt()..ceil(it + on / 2 / side + beyond).toInt() - 1
        }
        val down = range(view.y, screen.height)
        return Triple(zoom, range(view.x, screen.width), maxOf(down.first, 0)..minOf(down.last, (1 shl zoom) - 1))
    }

    /** Draw [view] on the whole [screen]. */
    fun draw(canvas: Canvas, view: MapView, screen: Size) {
        landed
        val (zoom, across, down) = lie(view, screen, 0f)
        val count = 1 shl zoom
        val side = edge * 2.0.pow(view.zoom - zoom)
        // On whole pixels, so two tiles meet without a gap.
        fun left(x: Int) = ((x - view.x / WIDE * count) * side + screen.width / 2).roundToInt()
        fun top(y: Int) = ((y - view.y / WIDE * count) * side + screen.height / 2).roundToInt()
        for (y in down) for (x in across) {
            draw(canvas, Tile(zoom, x.mod(count), y), Rect(left(x), top(y), left(x + 1), top(y + 1)))
        }
    }

    private fun draw(canvas: Canvas, tile: Tile, at: Rect) {
        painted[tile]?.let { return canvas.drawBitmap(it, null, at, SMOOTH) }
        // The part of the nearest tile above it that is there.
        for (up in 1..tile.zoom) {
            val above = Tile(tile.zoom - up, tile.x shr up, tile.y shr up)
            val picture = painted[above] ?: whole?.takeIf { above.zoom == 0 } ?: continue
            val part = edge.toFloat() / (1 shl up)
            val (left, top) = (tile.x - (above.x shl up)) * part to (tile.y - (above.y shl up)) * part
            val from = Rect(left.toInt(), top.toInt(), ceil(left + part).toInt(), ceil(top + part).toInt())
            canvas.drawBitmap(picture, from, at, SMOOTH)
            break
        }
        // Over it the four below that a zoom out leaves.
        for (i in 0..3) {
            val picture = painted[Tile(tile.zoom + 1, tile.x * 2 + i % 2, tile.y * 2 + i / 2)] ?: continue
            val (left, top) = at.left + at.width() * (i % 2) / 2 to at.top + at.height() * (i / 2) / 2
            canvas.drawBitmap(picture, null, Rect(left, top, left + (at.width() + 1) / 2, top + (at.height() + 1) / 2), SMOOTH)
        }
    }

    private companion object {
        val SMOOTH = Paint(Paint.FILTER_BITMAP_FLAG)
        val painting = Dispatchers.Default.limitedParallelism(4)
    }
}

/** What lies at [zoom] between [stops], each a level and its number, as the desktop's style interpolates. */
internal fun between(zoom: Int, vararg stops: Pair<Int, Float>): Float {
    val next = stops.indexOfFirst { zoom < it.first }
    if (next <= 0) return if (next == 0) stops.first().second else stops.last().second
    val (from, to) = stops[next - 1] to stops[next]
    return from.second + (to.second - from.second) * (zoom - from.first) / (to.first - from.first)
}
