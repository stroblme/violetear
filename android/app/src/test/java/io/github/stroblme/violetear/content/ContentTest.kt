package io.github.stroblme.violetear.content

import android.app.DownloadManager
import io.github.stroblme.violetear.ffi.ContentCount
import org.junit.Assert.assertEquals
import org.junit.Test

class ContentTest {
    @Test
    fun `the switch says what it downloads, how much came and how far the photos are indexed`() {
        assertEquals("Downloads 380 MB", line(Standing.Off(379_744_174), null))
        assertEquals("nothing is left to download", null, line(Standing.Off(), ContentCount(5u, 5u)))
        assertEquals("why it ended", line(Standing.Off(379_744_174, "why it ended"), null))
        assertEquals("91 of 380 MB", line(Standing.Coming(91_424_672, 379_744_174, waits = false), null))
        assertEquals("0 of 380 MB, waiting for Wi-Fi", line(Standing.Coming(0, 379_744_174, waits = true), null))
        assertEquals("300 of 1200 photos indexed, the rest while the phone charges", line(Standing.On, ContentCount(1200u, 900u)))
        assertEquals("1 photo indexed", line(Standing.On, ContentCount(1u, 0u)))
        assertEquals("no library is open", null, line(Standing.On, null))
    }

    @Test
    fun `a download that failed says why`() {
        assertEquals("the server answered 404", broken(404))
        assertEquals("this phone's storage is full", broken(DownloadManager.ERROR_INSUFFICIENT_SPACE))
        assertEquals("it broke off", broken(DownloadManager.ERROR_HTTP_DATA_ERROR))
    }
}
