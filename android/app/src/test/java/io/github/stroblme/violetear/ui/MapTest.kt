package io.github.stroblme.violetear.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import io.github.stroblme.violetear.ffi.MapView
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class MapTest {
    private val screen = Size(1000f, 2000f)

    private fun MapView.by(by: Double, at: Offset, pan: Offset = Offset.Zero) = by(by, at, pan, screen, density = 2f, least = 2.0)

    @Test
    fun `a zoom keeps the place under the fingers and a pan goes round the world but not past a pole`() {
        val from = MapView(130.0, 100.0, 5.0)
        val under = from.lies(133.0, 97.0, 2f)
        val zoomed = from.by(1.5, under, Offset(20f, -10f))
        assertEquals(6.5, zoomed.zoom, 0.0)
        val now = zoomed.lies(133.0, 97.0, 2f)
        assertEquals(under.x + 20f, now.x, 0.01f)
        assertEquals(under.y - 10f, now.y, 0.01f)
        assertEquals("one more than there is", 18.0, from.by(99.0, Offset.Zero).zoom, 0.0)

        // At zoom 2 a world point takes 8 pixels, so the screen is 250 points high.
        val out = from.by(-9.0, Offset.Zero, Offset(131f * 8, 4000f))
        assertEquals(MapView(255.0, 125.0, 2.0), out)
        assertEquals("the short way over the antimeridian", 16f, out.lies(1.0, 125.0, 2f).x, 0f)
    }

    @Test
    fun `of two names that overlap the one of the lower rank shows, whatever hides that one`() {
        fun label(text: String, x: Double, y: Double = 100.0) = Label(text, false, x, y, width = 40f, height = 10f)
        // In the order of their ranks, ten pixels a world point.
        val names = listOf(label("Bern", 100.0), label("Thun", 103.0), label("Brig", 106.0), label("Sion", 103.0, 102.0), label("Suva", 255.0), label("Apia", 1.0))
        assertEquals(listOf("Bern", "Brig", "Sion", "Suva"), clear(names, scale = 10.0, room = 2f).map { it.text })
        assertEquals(names, clear(names, scale = 40.0, room = 2f))
    }

    @Test
    fun `what lies over the grid is there once, so Back never nests`() {
        val photo = Over().opened("a")
        val map = photo.mapped()
        assertTrue(map.mapInFront)
        assertEquals("the photo is there again", photo.photo, map.back().photo)
        val other = map.opened("b", from = "4/1/1")
        assertEquals("b", other.photo)
        assertTrue(!other.mapInFront && other.back().mapInFront)
        assertEquals(Over(), other.back().back())
        // From there its own place, whose map takes that of the one before.
        assertEquals("b", other.mapped().back().photo)
        assertEquals(Over(), other.mapped().back().back())
    }
}
