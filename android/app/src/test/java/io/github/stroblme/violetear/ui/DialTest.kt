package io.github.stroblme.violetear.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class DialTest {
    @Test
    fun `the dial holds on to zero, counts tenths and stops at 45`() {
        val turned = listOf(-0.4f, 0.49f, 0.5f, -3.26f, 44.96f, 60f, -60f)
        assertEquals(listOf(0f, 0f, 0.5f, -3.3f, 45f, 45f, -45f), turned.map(::snapped))
    }
}
