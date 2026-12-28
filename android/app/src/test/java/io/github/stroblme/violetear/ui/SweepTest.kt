package io.github.stroblme.violetear.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import org.junit.Assert.assertEquals
import org.junit.Test

/** A finger that rests on a tile and goes on selects every photo from there to where it is. */
class SweepTest {
    @Test
    fun `a sweep takes the photos up to the finger, lets go of them as it comes back and keeps what was selected`() {
        val keys = listOf("a", "b", null, "d", "e")
        assertEquals(setOf("e", "b", "d"), swept(setOf("e"), keys, "b", 3))
        assertEquals(setOf("e", "b"), swept(setOf("e"), keys, "b", 1))
        assertEquals("back past where it began", setOf("e", "a", "b"), swept(setOf("e"), keys, "b", 0))
        assertEquals("a photo gone meanwhile", setOf("e"), swept(setOf("e"), keys, "gone", 3))
    }

    @Test
    fun `a finger beside the tiles takes what lies between them and where it began`() {
        // Two days of two in a row under headers of 40, the first with a single tile in its last row.
        fun tile(x: Int, y: Int) = IntRect(IntOffset(x, y), IntSize(100, 100))
        val tiles = listOf(0 to tile(0, 40), 1 to tile(102, 40), 2 to tile(0, 142), 3 to tile(0, 284), 4 to tile(102, 284))
        fun at(x: Float, y: Float, from: Int) = reached(tiles, Offset(x, y), from)
        assertEquals("on a tile", listOf(1, 1), listOf(at(150f, 90f, 0), at(150f, 90f, 4)))
        assertEquals("beside a day's last", 2, at(150f, 190f, 0))
        assertEquals("on a header, from above and from below", listOf(2, 3), listOf(at(150f, 260f, 0), at(150f, 260f, 4)))
        assertEquals("past either end", listOf(4, 0), listOf(at(10f, 900f, 0), at(10f, -50f, 4)))
        assertEquals("from out of sight", listOf(4, 0), listOf(at(150f, 300f, -9), at(10f, 50f, 99)))
    }
}
