package io.github.stroblme.violetear.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import io.github.stroblme.violetear.back
import io.github.stroblme.violetear.turned
import kotlin.math.roundToInt
import org.junit.Assert.assertEquals
import org.junit.Test

class ZoomTest {
    private val screen = Size(1000f, 2000f)
    private val shown = Size(1000f, 600f)

    @Test
    fun `a zoom keeps the place under the finger and leaves no gap the photo could fill`() {
        val twice = Zoom().by(2f, Offset(200f, 1000f), Offset.Zero, shown, screen)
        assertEquals(Zoom(2f, Offset(300f, 0f)), twice)
        // The photo's left edge stops at the screen's, and it stays in the middle where it is less high than the screen.
        assertEquals(Zoom(2f, Offset(500f, 0f)), twice.by(1f, Offset.Zero, Offset(900f, 900f), shown, screen))
        assertEquals(Zoom(), twice.by(0.25f, Offset(200f, 1000f), Offset.Zero, shown, screen))
        assertEquals("a photo with more pixels goes on to one for each of the screen's", 12f, Zoom().by(99f, Offset(500f, 1000f), Offset.Zero, shown, screen, most = 12f).scale)
    }

    @Test
    fun `the part on the screen is what a zoom leaves in view, without the bars beside the photo`() {
        assertEquals(Rect(0f, 0f, 1f, 1f), Zoom().part(shown, screen))
        // Ten times, 10000 by 6000, its middle 1000 right of the screen's and 500 above it.
        val part = Zoom(10f, Offset(1000f, -500f)).part(shown, screen)
        assertEquals(listOf(3500, 4167, 4500, 7500), listOf(part.left, part.top, part.right, part.bottom).map { (it * 10_000).roundToInt() })
    }

    @Test
    fun `a photo comes out of its tile as the tile crops it and goes to where a zoom has it`() {
        val tile = Rect(700f, 300f, 1000f, 600f)
        val from = covering(tile, shown, screen)
        assertEquals("as high as the tile and past it to both sides", Rect(600f, 300f, 1100f, 600f), from.lies(shown, screen))
        val zoom = Zoom(3f, Offset(200f, -100f))
        assertEquals(listOf(from, Zoom(1.75f, Offset(275f, -325f)), zoom), listOf(0f, 0.5f, 1f).map { lerp(from, zoom, it) })
    }

    @Test
    fun `a photo is turned upright by its EXIF and back to how its file holds it`() {
        // The top of the file's left half, which each orientation puts into another corner.
        val stored = Rect(0f, 0f, 0.5f, 0.25f)
        val upright = listOf(
            Rect(0f, 0f, 0.5f, 0.25f), Rect(0.5f, 0f, 1f, 0.25f), Rect(0.5f, 0.75f, 1f, 1f), Rect(0f, 0.75f, 0.5f, 1f),
            Rect(0f, 0f, 0.25f, 0.5f), Rect(0.75f, 0f, 1f, 0.5f), Rect(0.75f, 0.5f, 1f, 1f), Rect(0f, 0.5f, 0.25f, 1f),
        )
        upright.forEachIndexed { at, lies ->
            assertEquals("orientation ${at + 1}", lies, stored.turned(at + 1))
            assertEquals("back from ${at + 1}", stored, lies.turned(back(at + 1)))
        }
    }
}
