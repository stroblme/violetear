package io.github.stroblme.colibri.content

import android.app.DownloadManager
import org.junit.Assert.assertEquals
import org.junit.Test

class ContentTest {
    @Test
    fun `a download that failed says why`() {
        assertEquals("the server answered 404", broken(404))
        assertEquals("this phone's storage is full", broken(DownloadManager.ERROR_INSUFFICIENT_SPACE))
        assertEquals("it broke off", broken(DownloadManager.ERROR_HTTP_DATA_ERROR))
    }
}
