package io.github.stroblme.violetear.ui

import androidx.compose.runtime.BroadcastFrameClock
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class GrowTest {
    @Test
    fun `a frame that took long holds a photo up and is not leapt over`() = runBlocking {
        val frames = BroadcastFrameClock()
        val steady = Steady(frames)
        val seen = mutableListOf<Long>()
        val moves = launch(Dispatchers.Unconfined) { repeat(5) { steady.withFrameNanos { seen += it / 1_000_000 } } }
        for (at in listOf(1000L, 1016L, 1300L, 1316L, 1349L)) frames.sendFrame(at * 1_000_000)
        moves.join()
        assertEquals(listOf(0L, 16L, 64L, 80L, 113L), seen)
    }
}
