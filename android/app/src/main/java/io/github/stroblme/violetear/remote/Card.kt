package io.github.stroblme.violetear.remote

import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import io.github.stroblme.violetear.Cell
import io.github.stroblme.violetear.cells
import io.github.stroblme.violetear.ffi.CardShot
import io.github.stroblme.violetear.photos
import java.time.LocalDate
import kotlin.math.abs

/** The photos on the camera's card, as far as the session listed them for the screen that shows them. */
data class Card(
    /** How often the card was opened anew, after which the photos' numbers name others. */
    val opened: Int = 0,
    /** How often the session told of the listing since, which [listed] lags behind until it is read. */
    val news: Int = 0,
    /** Every photo listed, newest first. */
    val listed: List<CardShot> = emptyList(),
    /**
     * Those the screen shows, without the last day while more of it may come. The camera hands out a
     * long day in pages from its first shot on, which would push away what is in view.
     */
    val shots: List<CardShot> = emptyList(),
    /** [shots] as the grid lays them out. */
    val cells: List<Cell> = emptyList(),
    /** More was asked for and is not [listed] yet. */
    val listing: Boolean = true,
    /** The card has no more photos. */
    val end: Boolean = false,
    /** Why the card is not listed, or not further. */
    val problem: String? = null,
) {
    /** The card with [listed] read, each photo marked as the library has it now. */
    internal fun with(listed: List<CardShot>): Card {
        val sorted = listed.sortedByDescending { it.taken }
        // A day shown before a listing that broke off goes on stays.
        val coming = sorted.lastOrNull()?.day?.takeUnless { end || problem != null || it == shots.lastOrNull()?.day }
        val shown = if (coming == null) sorted else sorted.takeWhile { it.day != coming }
        return copy(listed = sorted, shots = shown, cells = cells(shown) { it.day.toString() }, listing = false)
    }
}

/** The day it was taken by the camera's clock, which the camera tells as if that were UTC. */
val CardShot.day: LocalDate get() = LocalDate.ofEpochDay((taken / 86_400_000u).toLong())

/** Its long side over the short one, 3 to 2 where the camera does not say. */
val CardShot.shape: Float
    get() = if (width == 0u || height == 0u) 1.5f else maxOf(width, height).toFloat() / minOf(width, height).toFloat()

/** A fetch from the card, [done] of its [of] photos over and [part] of all their bytes there, [seeking] the others on the card again after the camera went away. */
data class Fetch(val done: Int, val of: Int, val part: Float, val seeking: Boolean = false) {
    val left get() = of - done

    override fun toString() = if (seeking) "Looking for ${photos(left)} to fetch" else "Fetching ${done + 1} of $of"
}

/** The width over the height of a photo of [shape] in a picture of [ratio], lying or upright, `null` where it is neither. */
internal fun lies(ratio: Float, shape: Float): Float? = listOf(shape, 1 / shape).find { abs(ratio / it - 1) < 0.02f }

/**
 * Where a photo of [shape] lies in its preview of [width] × [height], which the camera fills up
 * with black where it has another shape. [black] says which pixels are, and where none of the bars
 * there would be is, all of it is the photo.
 */
internal fun bare(width: Int, height: Int, shape: Float, black: (x: Int, y: Int) -> Boolean): IntRect {
    val whole = IntRect(0, 0, width, height)
    if (lies(width.toFloat() / height, shape) != null) return whole
    val few = maxOf(1, height / 120)
    // Upright first, whose bars are the wider ones and so the surer sign.
    for (ratio in listOf(1 / shape, shape)) {
        val size = IntSize(minOf(width, (height * ratio).toInt()), minOf(height, (width / ratio).toInt()))
        val at = IntOffset((width - size.width + 1) / 2, (height - size.height + 1) / 2)
        // The outer half of each bar, as the photo's edge blurs into the inner one.
        val xs = if (at.x > 0) (0..at.x / 2 step few) else (0 until width step few)
        val ys = if (at.y > 0) (0..at.y / 2 step few) else (0 until height step few)
        if (xs.all { x -> ys.all { y -> black(x, y) && black(width - 1 - x, height - 1 - y) } }) return IntRect(at, size)
    }
    return whole
}
