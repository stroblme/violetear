package io.github.stroblme.colibri.remote

import io.github.stroblme.colibri.ffi.CameraEvent
import io.github.stroblme.colibri.ffi.Choice
import io.github.stroblme.colibri.ffi.Setting
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

private const val APERTURE: UShort = 0x5007u

/** What the Camera screen shows as the session tells its news. */
class RemoteStateTest {
    private val stops = listOf(500L to "f/5", 560L to "f/5.6", 630L to "f/6.3").map { (value, label) -> Choice(value, label) }

    private fun at(stop: Int) = CameraEvent.Settings(listOf(Setting(APERTURE, "Aperture", stops[stop], stops)))

    private val up = RemoteState(Link.Connecting).heard(CameraEvent.Connected("ILCE-7CM2")).heard(at(1))

    @Test
    fun `a pick the camera does not take goes back with a word on it`() {
        val pick = Pick(APERTURE, stops[0])
        val asked = up.picked(pick).heard(at(1))
        assertEquals(pick, asked.picks[APERTURE])
        val back = asked.gaveUp(pick)
        assertNull(back.picks[APERTURE])
        assertEquals(stops[1], back.settings.single().current)
        assertEquals("The camera kept Aperture at f/5.6 instead of f/5", back.message)

        val refused = asked.heard(CameraEvent.Refused(APERTURE, "Cannot set f/5: no"))
        assertEquals("Cannot set f/5: no" to emptyMap<UShort, Pick>(), refused.message to refused.picks)
    }

    @Test
    fun `a pick the camera took or another replaced is not given up`() {
        val (first, second) = Pick(APERTURE, stops[0]) to Pick(APERTURE, stops[2])
        val asked = up.picked(first).picked(second)
        assertEquals(asked, asked.gaveUp(first))
        val taken = asked.heard(at(2))
        assertNull(taken.picks[APERTURE])
        assertEquals(taken, taken.gaveUp(second))
    }

    @Test
    fun `a camera that goes says why and the shots that wait outlive it, and one let go of says nothing`() {
        val waiting = CameraEvent.Waiting(1u, "Cannot save the shot DSC00001.JPG: disk full", false)
        val gone = up.heard(waiting).heard(CameraEvent.Ended("Cannot reach the camera"))
        assertEquals(Triple(Link.Down, "Cannot reach the camera", true), Triple(gone.link, gone.why, gone.dropped))
        assertEquals(waiting to false, gone.waiting to gone.done)
        assertEquals(true, gone.heard(CameraEvent.Waiting(0u, "", false)).done)
        assertNull(up.copy(link = Link.Ending).heard(CameraEvent.Ended("late")).why)
    }
}
