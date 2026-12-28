package io.github.stroblme.violetear

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class PicturesTest {
    @get:Rule
    val temp = TemporaryFolder()

    @Test
    fun `a full folder lets go of what was used longest ago`() {
        // Used in another order than made.
        for ((name, used) in listOf("a" to 4L, "b" to 1L, "c" to 3L, "d" to 2L)) {
            File(temp.root, name).apply { writeBytes(ByteArray(10)); setLastModified(used * 1000) }
        }
        fun left() = temp.root.list().orEmpty().sorted()
        temp.root.trim(40)
        assertEquals(listOf("a", "b", "c", "d"), left())
        temp.root.trim(25)
        assertEquals(listOf("a", "c"), left())
        File(temp.root, "gone").trim(0)
    }
}
