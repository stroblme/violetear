package io.github.stroblme.colibri.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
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
    }
}
