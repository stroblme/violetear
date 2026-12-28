package io.github.stroblme.violetear.ui

import org.junit.Assert.assertEquals
import org.junit.Test

/** A folder the system picker names is opened by the real path its document id spells out. */
class VolumePathTest {
    private val primary = "/storage/emulated/0"

    @Test
    fun `shared storage and a removable volume name their path`() {
        assertEquals("$primary/Pictures/Trips", volumePath("primary:Pictures/Trips", primary))
        assertEquals("/storage/1A2B-3C4D/DCIM", volumePath("1A2B-3C4D:DCIM", primary))
        assertEquals(primary, volumePath("primary:", primary))
    }

    /** Downloads names a path in a `raw:` id alone, and another provider never, so those are refused. */
    @Test
    fun `only shared storage and a raw id of downloads name a path`() {
        val storage = "com.android.externalstorage.documents"
        val downloads = "com.android.providers.downloads.documents"
        assertEquals("$primary/DCIM", treePath(storage, "primary:DCIM", primary))
        assertEquals("$primary/Download/Trip", treePath(downloads, "raw:$primary/Download/Trip", primary))
        assertEquals(null, treePath(downloads, "msf:42", primary))
        assertEquals(null, treePath("com.google.android.apps.docs.storage", "acc=1;doc=2", primary))
    }
}
