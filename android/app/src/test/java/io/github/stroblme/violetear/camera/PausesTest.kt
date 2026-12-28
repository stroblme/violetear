package io.github.stroblme.violetear.camera

import org.junit.Assert.assertEquals
import org.junit.Test

/** A camera in range may be switched off, so how often it is tried is what the phone's battery pays. */
class PausesTest {
    @Test
    fun `the pauses grow to three minutes and start over once a place was sent`() {
        val pauses = Pauses()
        val waits = (1..6).map { pauses.failed(now = it * 1_000_000L, reached = true, near = true) }
        assertEquals(listOf<Long?>(15_000, 30_000, 60_000, 120_000, 180_000, 180_000), waits)
        pauses.linked()
        assertEquals(15_000L, pauses.failed(now = 9_000_000, reached = true, near = true))
    }

    @Test
    fun `the camera appearing right after a try is that try's own doing and shortens no pause`() {
        val pauses = Pauses()
        repeat(4) { pauses.failed(now = 1_000_000, reached = true, near = true) }
        assertEquals(100_000L, pauses.appeared(now = 1_020_000))
        assertEquals("one that appears later was switched on", 0L, pauses.appeared(now = 1_070_000))
        assertEquals("and has its short pauses again", 15_000L, pauses.failed(now = 1_080_000, reached = true, near = true))
    }

    @Test
    fun `a camera that is gone is tried twice and then waited for`() {
        val pauses = Pauses()
        assertEquals(0L, pauses.appeared(now = 5))
        val waits = (1..2).map { pauses.failed(now = it * 1_000L, reached = false, near = false) }
        assertEquals(listOf<Long?>(15_000, null), waits)
        assertEquals("nothing but the camera brings this about", 0L, pauses.appeared(now = 5_000))
        // Android may report a camera gone that still answers.
        assertEquals(60_000L, pauses.failed(now = 6_000, reached = true, near = false))
    }

    @Test
    fun `a camera that refuses for good is left alone until it comes back`() {
        val pauses = Pauses()
        assertEquals(null, pauses.failed(now = 1_000_000, reached = true, near = true, hopeless = true))
        assertEquals(null, pauses.appeared(now = 1_020_000))
        assertEquals(0L, pauses.appeared(now = 2_000_000))
    }
}
