package io.github.stroblme.colibri

import io.github.stroblme.colibri.ffi.PhotoRow
import org.junit.Assert.assertEquals
import org.junit.Test

/** The library lists its photos under their capture days, in the core's order, newest first. */
class DaysTest {
    @Test
    fun `photos go under their days in the order the core lists them, the undated last`() {
        val rows = listOf(
            PhotoRow("Alps/b.jpg", "2026-12-23"),
            PhotoRow("a.jpg", "2026-12-23"),
            PhotoRow("Alps/c.jpg", "2025-08-01"),
            PhotoRow("Scans/d.png", null),
        )
        assertEquals(
            listOf(
                Day("2026-12-23", listOf("Alps/b.jpg", "a.jpg")),
                Day("2025-08-01", listOf("Alps/c.jpg")),
                Day(null, listOf("Scans/d.png")),
            ),
            days(rows),
        )
    }
}
