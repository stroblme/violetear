package io.github.stroblme.violetear.ui

import io.github.stroblme.violetear.cells
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ColumnsTest {
    @Test
    fun `the tiles grow and shrink with the fingers through every number of columns, and the grid fills the screen`() {
        var at = 3 to 1f
        val seen = mutableListOf<Int>()
        fun pinch(zoom: Float) {
            val before = at.second / at.first
            at = pinched(at.first, at.second * zoom) { if (it == 2) 1f else it / (it - 1f) }
            val (count, scale) = at
            seen += count
            assertTrue("no gap at $at", scale >= 0.97f)
            if (scale / count in 0.21f..0.49f) assertEquals("no jump at $at", before * zoom, scale / count, 0.001f)
        }
        repeat(40) { pinch(1.02f) }
        repeat(80) { pinch(0.98f) }
        repeat(80) { pinch(1.02f) }
        assertEquals(listOf(3, 2, 3, 4, 5, 4, 3, 2), seen.fold(emptyList<Int>()) { all, n -> if (all.lastOrNull() == n) all else all + n })
        assertEquals(2 to 1f, at)
    }

    @Test
    fun `what lies under the fingers stays there as the columns change`() {
        // Seven photos of one day and two of the next under headers of 40, with 2 between.
        val cells = cells(List(7) { "a" } + List(2) { "b" }) { it }
        val (three, two) = tops(cells, 3, 40, 100, 2) to tops(cells, 2, 40, 150, 2)
        // The fifth photo, in the middle of the second of three rows, comes to the third of four.
        assertEquals(listOf(144, 346), listOf(three[5], two[5]))
        assertEquals(346 + 75 - 120, kept(three, two, top = 74, below = 120, column = 1))
        assertEquals("and back", 74, kept(two, three, top = 301, below = 120, column = 0))
        assertEquals("at the top", 0, kept(two, three, top = 0, below = 60, column = 0))
        assertEquals("beside a day's last photo it is that one", two[7] + 75 - 10, kept(three, two, top = three[7] + 40, below = 10, column = 2))
    }
}
