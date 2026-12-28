package io.github.stroblme.violetear.remote

import androidx.compose.ui.unit.IntRect
import io.github.stroblme.violetear.Cell
import io.github.stroblme.violetear.ffi.CameraEvent
import io.github.stroblme.violetear.ffi.CardShot
import io.github.stroblme.violetear.ffi.Choice
import io.github.stroblme.violetear.ffi.Setting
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
    fun `the value the camera stands at is asked for again only while another is on its way`() {
        val aperture = up.settings.single()
        assertEquals(listOf(true, false), listOf(0, 1).map { up.asks(aperture, stops[it]) })
        val asked = up.picked(Pick(APERTURE, stops[0]))
        assertEquals("back before the camera reported the first", true, asked.asks(aperture, stops[1]))
        val taken = asked.heard(at(0))
        assertEquals(false, taken.asks(taken.settings.single(), stops[0]))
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

    private fun shot(number: Int, day: Int, minute: Int = 0) =
        CardShot(number.toUInt(), "DSC0000$number.JPG", (day * 86_400_000L + minute * 60_000L).toULong(), 14_000_000u, 7008u, 4672u, false)

    /** [this] once the screen read what was listed. */
    private fun RemoteState.read(vararg shots: CardShot) = copy(card = card!!.with(card.listed + shots))

    private fun RemoteState.shown() = card!!.shots.map { it.number.toInt() }

    @Test
    fun `the card's photos show under their days once a day is whole, and what comes later lands below`() {
        val open = up.copy(card = Card()).heard(CameraEvent.CardOpened)
        assertEquals(true, open.card!!.listing)
        // A long day comes from its first shot on, a page at a time.
        val first = open.heard(CameraEvent.CardListed(false)).read(shot(2, day = 9, minute = 2), shot(1, day = 9, minute = 1))
        assertEquals(emptyList<Int>() to false, first.shown() to first.card!!.listing)
        val next = first.heard(CameraEvent.CardListed(false)).read(shot(3, day = 9, minute = 3), shot(4, day = 7))
        assertEquals(listOf(3, 2, 1), next.shown())
        assertEquals(listOf(Cell.Day("1970-01-10"), Cell.Photo(0), Cell.Photo(1), Cell.Photo(2)), next.card!!.cells)
        val end = next.heard(CameraEvent.CardListed(true)).read()
        assertEquals(listOf(3, 2, 1, 4) to true, end.shown() to end.card!!.end)

        // Marked after a walk, each stays in its place.
        val marked = end.copy(card = end.card.with(end.card.listed.map { it.copy(held = true) }))
        assertEquals(end.card.cells, marked.card!!.cells)
        assertEquals(true, marked.card.shots.all { it.held })
        assertEquals(emptyList<Int>(), end.heard(CameraEvent.CardOpened).shown())
    }

    @Test
    fun `a listing that broke off says why under what there is, which stays as it goes on`() {
        val why = "Cannot list the card: FTP Transfer is on"
        val locked = up.copy(card = Card()).heard(CameraEvent.CardFailed(why)).read()
        assertEquals(Triple(why, false, false), locked.card!!.run { Triple(problem, listing, end) })

        val broke = up.copy(card = Card()).heard(CameraEvent.CardListed(false)).read(shot(1, day = 9, minute = 1)).heard(CameraEvent.CardFailed(why)).read()
        assertEquals(listOf(1), broke.shown())
        val again = broke.copy(card = broke.card!!.copy(listing = true, problem = null))
        assertEquals(listOf(2, 1), again.heard(CameraEvent.CardListed(false)).read(shot(2, day = 9, minute = 2)).shown())
        assertNull(up.heard(CameraEvent.CardOpened).heard(CameraEvent.CardListed(true)).card)
    }

    @Test
    fun `a fetch says which photo it is at until it is over or stopped, and what is lost with the camera`() {
        val fetching = up.heard(CameraEvent.Fetching(2u, 12u, 42_000_000u, 168_000_000u, false))
        assertEquals("Fetching 3 of 12" to 0.25f, fetching.fetch.toString() to fetching.fetch!!.part)
        assertEquals("Connected" to "Fetching 3 of 12", up.stands to fetching.stands)
        assertNull(fetching.heard(CameraEvent.Fetching(12u, 12u, 168_000_000u, 168_000_000u, false)).fetch)
        assertNull(fetching.heard(CameraEvent.Fetching(0u, 0u, 0u, 0u, false)).fetch)
        assertEquals(Triple("Stop fetching?", "10 photos stay on the camera's card.", "Stop"), fetching.lost())
        // As Disconnect leaves it, whatever the session still tells of it.
        val left = fetching.copy(link = Link.Ending, fetch = null).heard(CameraEvent.Fetching(3u, 12u, 56_000_000u, 168_000_000u, false))
        assertNull(left.heard(CameraEvent.Ended(null)).fetch)
    }

    @Test
    fun `what a camera that went away left to fetch is said until it goes on, and is asked about meanwhile`() {
        val goesOn = "5 photos still to fetch."
        val gone = up.heard(CameraEvent.Fetching(7u, 12u, 98_000_000u, 168_000_000u, false)).heard(CameraEvent.Ended("Cannot reach the camera"))
        assertEquals("Cannot reach the camera. $goesOn" to null, gone.why to gone.message)
        assertNull(gone.stands)
        assertEquals("nothing holds the app in the foreground", true, gone.done)
        assertEquals(Triple("Stop fetching?", "5 photos stay on the camera's card.", "Stop"), gone.lost())
        assertEquals("one given up is promised no more", "Cannot reach the camera", gone.copy(fetch = null).why)

        fun again(from: RemoteState) = from.copy(link = Link.Connecting, broke = null)
        val failed = again(gone).heard(CameraEvent.Ended("Cannot connect the camera"))
        assertEquals("Cannot connect the camera. $goesOn", failed.why)
        val calledOff = again(failed).copy(link = Link.Ending).heard(CameraEvent.Ended(null))
        assertEquals(null to 5, calledOff.why to calledOff.fetch?.left)

        val seeking = again(calledOff).heard(CameraEvent.Connected("ILCE-7CM2")).heard(CameraEvent.Fetching(7u, 12u, 98_000_000u, 168_000_000u, true))
        assertEquals("Looking for 5 photos to fetch", seeking.fetch.toString())
        val found = seeking.heard(CameraEvent.Fetching(7u, 12u, 98_000_000u, 168_000_000u, false))
        assertEquals("Fetching 8 of 12", found.fetch.toString())
    }

    @Test
    fun `a preview is cut to the photo where the camera filled it up with black`() {
        /** A preview of [width] × [height] that is black but for [photo]. */
        fun cut(width: Int, height: Int, shape: Float, photo: IntRect) =
            bare(width, height, shape) { x, y -> x !in photo.left until photo.right || y !in photo.top until photo.bottom }
        val lying = IntRect(0, 7, 160, 113)
        assertEquals(lying, cut(160, 120, 1.5f, lying))
        val upright = IntRect(40, 0, 120, 120)
        assertEquals(upright, cut(160, 120, 1.5f, upright))
        val whole = IntRect(0, 0, 1616, 1080)
        assertEquals("the shape is the photo's own", whole, cut(1616, 1080, 1.5f, IntRect(0, 0, 0, 0)))
        assertEquals("no bar is black", IntRect(0, 0, 160, 120), cut(160, 120, 1.5f, IntRect(0, 0, 160, 120)))
        assertEquals(IntRect(0, 86, 1616, 995), cut(1616, 1080, 16 / 9f, IntRect(0, 86, 1616, 995)))
    }
}
