package io.github.stroblme.colibri.ui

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
}
