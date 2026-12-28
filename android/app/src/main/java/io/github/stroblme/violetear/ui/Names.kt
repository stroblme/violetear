package io.github.stroblme.violetear.ui

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Typeface
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.sp
import io.github.stroblme.violetear.ffi.MapView
import io.github.stroblme.violetear.ffi.Name
import io.github.stroblme.violetear.ffi.worldNames
import kotlin.math.abs
import kotlin.math.ceil
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** A name of the world as wide and as high as it is drawn, in pixels, its middle on the world point ([x], [y]). */
internal class Label(val text: String, val country: Boolean, val x: Double, val y: Double, val width: Float, val height: Float)

/**
 * The names of the countries and the cities in the desktop's sizes and colours. Which of them show is
 * worked out once for the whole world at a whole zoom level, where they lie closest together, so
 * neither a pan nor a zoom within the level changes it.
 */
internal class Names(page: Color, ink: Color, private val density: Density) {
    private val city = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ink.toArgb() }
    private val country = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = ink.copy(alpha = 0.7f).compositeOver(page).toArgb()
        typeface = Typeface.DEFAULT_BOLD
        letterSpacing = 0.1f
    }

    private var all: List<Name>? = null
    private val levels = HashMap<Int, List<Label>>()
    private val working = Mutex()

    /** The names the whole [level] shows. */
    suspend fun at(level: Int): List<Label> = withContext(Dispatchers.Default) {
        working.withLock {
            levels.getOrPut(level) {
                val names = all ?: worldNames().sortedWith(compareBy({ it.rank }, { !it.country })).also { all = it }
                val (city, country) = Paint(city) to Paint(country)
                size(level, city, country)
                val shown = names.filter { it.zoom <= level }.map {
                    val text = if (it.country) it.text.uppercase() else it.text
                    val paint = if (it.country) country else city
                    Label(text, it.country, it.x, it.y, paint.measureText(text), paint.textSize)
                }
                clear(shown, MapView(0.0, 0.0, level.toDouble()).scale(density.density), 2 * density.density)
            }
        }
    }

    private fun size(level: Int, city: Paint, country: Paint) = with(density) {
        city.textSize = between(level, 4 to 11f, 12 to 15f).sp.toPx()
        country.textSize = between(level, 2 to 10f, 6 to 14f).sp.toPx()
    }

    /** Draw those of [labels], the names of [level], that a [screen] shows of [view], on every copy of the world. */
    fun draw(canvas: Canvas, labels: List<Label>, level: Int, view: MapView, screen: Size) {
        size(level, city, country)
        val scale = view.scale(density.density)
        val wide = WIDE * scale
        for (label in labels) {
            val y = (label.y - view.y) * scale + screen.height / 2
            if (y < -label.height || y > screen.height + label.height) continue
            val paint = if (label.country) country else city
            // The first copy whose end is on the screen, and those after it.
            var x = (label.x - view.x) * scale + (screen.width - label.width) / 2
            x += ceil((-label.width - x) / wide) * wide
            while (x < screen.width) {
                canvas.drawText(label.text, x.toFloat(), (y - (paint.ascent() + paint.descent()) / 2).toFloat(), paint)
                x += wide
            }
        }
    }
}

/** Those of [labels] that overlap none of those kept before them, [room] pixels around each, where a world point is [scale] pixels. */
internal fun clear(labels: List<Label>, scale: Double, room: Float): List<Label> {
    val high = (labels.maxOfOrNull { it.height } ?: return emptyList()) + 2 * room
    // Each by the row it lies in, so it is held against its neighbours alone.
    val rows = HashMap<Int, MutableList<Label>>()
    return labels.filter { label ->
        val row = (label.y * scale / high).toInt()
        val free = (row - 1..row + 1).none { near ->
            rows[near].orEmpty().any {
                abs(Math.IEEEremainder(it.x - label.x, WIDE)) * scale < (it.width + label.width) / 2 + 2 * room &&
                    abs(it.y - label.y) * scale < (it.height + label.height) / 2 + 2 * room
            }
        }
        if (free) rows.getOrPut(row) { mutableListOf() } += label
        free
    }
}
