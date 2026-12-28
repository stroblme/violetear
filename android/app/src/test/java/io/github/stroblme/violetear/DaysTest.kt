package io.github.stroblme.violetear

import io.github.stroblme.violetear.ffi.Flag
import io.github.stroblme.violetear.ffi.PhotoRow
import io.github.stroblme.violetear.ui.Theme
import io.github.stroblme.violetear.ui.Way
import io.github.stroblme.violetear.ui.at
import io.github.stroblme.violetear.ui.day
import io.github.stroblme.violetear.ui.moved
import io.github.stroblme.violetear.ui.theme
import io.github.stroblme.violetear.ui.title
import io.github.stroblme.violetear.ui.tops
import io.github.stroblme.violetear.ui.under
import org.junit.Assert.assertEquals
import org.junit.Test

private fun row(rel: String, day: String? = null, stars: Int = 0, flag: Flag = Flag.NONE) =
    PhotoRow(rel, emptyList(), day, stars.toUByte(), flag, null, null, 0)

private fun listed(vararg photos: PhotoRow) = photos.toList().let { LibraryState(photos = it, cells = cells(it)) }

/** The grid lists its photos under their capture days, in the core's order, newest first. */
class DaysTest {
    @Test
    fun `photos go under their days in the order the core lists them, the undated last`() {
        val photos = listOf(
            row("Alps/b.jpg", "2026-12-23"),
            row("a.jpg", "2026-12-23"),
            row("Alps/c.jpg", "2025-08-01"),
            row("Scans/d.png"),
        )
        assertEquals(
            listOf(
                Cell.Day("2026-12-23"), Cell.Photo(0), Cell.Photo(1),
                Cell.Day("2025-08-01"), Cell.Photo(2),
                Cell.Day(null), Cell.Photo(3),
            ),
            cells(photos),
        )
    }

    @Test
    fun `the closest matches come in their order under one heading that is no day`() {
        val cells = cells(listOf(row("a.jpg", "2025-08-01"), row("b.jpg"), row("c.jpg", "2026-12-23")), closest = true)
        assertEquals(listOf(Cell.Day(CLOSEST), Cell.Photo(0), Cell.Photo(1), Cell.Photo(2)), cells)
        assertEquals("Closest matches", title(CLOSEST))
        assertEquals(listOf(true, false, false), listOf(cells, cells(listOf(row("b.jpg"))), emptyList()).map { it.closest })
    }

    @Test
    fun `the photo in view is found again as others land above it, and the next one where it went`() {
        val old = listed(row("b.jpg", "2025-08-01"), row("c.jpg", "2025-08-01"))
        val now = listed(row("a.jpg", "2026-12-23"), row("b2.jpg", "2025-08-01"), row("c.jpg", "2025-08-01"))
        assertEquals("the day's header", 2, moved(old, now, 0))
        assertEquals("b.jpg went", 4, moved(old, now, 1))
        assertEquals(null, moved(old, listed(), 1))
    }

    @Test
    fun `the scroller finds the day of each place, rows of tiles under headers`() {
        val state = listed(
            row("a.jpg", "2026-12-23"), row("b.jpg", "2026-12-23"), row("c.jpg", "2026-12-23"),
            row("d.jpg", "2025-08-01"),
        )
        // Headers of 40 and tiles of 100 with 2 between, two in a row.
        val tops = tops(state.cells, 2, header = 40, row = 100, gap = 2)
        assertEquals(listOf(0, 42, 42, 144, 246, 288, 388), tops.toList())
        assertEquals("a row's first tile", 1, tops.at(143))
        assertEquals(listOf("2026-12-23", "2026-12-23", "2025-08-01", "2025-08-01"), listOf(0, 245, 246, 9_999).map { state.cells.day(tops.at(it)) })
    }

    @Test
    fun `a day's check has the photos under its header that can be selected`() {
        val cells = cells(listOf("23", "23", "23", "22", "21")) { it }
        val keys = listOf("a", null, "c", null, "e")
        assertEquals(listOf(listOf("a", "c"), emptyList(), listOf("e")), listOf(0, 4, 6).map { cells.under(it, keys) })
    }

    @Test
    fun `the grid goes down until it turns back by more than a finger shakes or reaches its top`() {
        val way = Way()
        val said = listOf(5, 30, 25, 400, 385, 383, 390, 370, 0, 10).map { way.to(it, 16); way.down }
        assertEquals(listOf(false, true, true, true, true, false, false, false, false, false), said)
        way.to(500, 16)
        way.from(9_000)
        way.to(9_000, 16)
        assertEquals("photos landing above it are no scroll", true, way.down)
    }

    @Test
    fun `a theme chosen is kept and none or an unknown one is the system's`() {
        assertEquals(Theme.entries, Theme.entries.map { theme(it.name) })
        assertEquals(listOf(Theme.System, Theme.System), listOf(theme(null), theme("Sepia")))
    }

    @Test
    fun `stars lift a reject and a reject takes the stars, as the core writes them`() {
        val rejected = row("a.jpg", stars = 4).flagged(Flag.REJECT)
        assertEquals(row("a.jpg", flag = Flag.REJECT), rejected)
        assertEquals(row("a.jpg", stars = 2), rejected.rated(2))
        assertEquals(row("a.jpg", stars = 2, flag = Flag.PICK), rejected.rated(2).flagged(Flag.PICK))
    }

    @Test
    fun `a sidecar waits for its photo in the trash, follows one gone for good and is forgotten with one back`() {
        assertEquals(Fate.WAITS, fate(folder = true, photo = false, sidecar = true, trashed = true))
        assertEquals(Fate.WAITS, fate(folder = false, photo = false, sidecar = false, trashed = false))
        assertEquals(Fate.FOLLOWS, fate(folder = true, photo = false, sidecar = true, trashed = false))
        assertEquals(Fate.FORGOTTEN, fate(folder = true, photo = true, sidecar = true, trashed = false))
        assertEquals(Fate.FORGOTTEN, fate(folder = true, photo = false, sidecar = false, trashed = true))
    }
}
