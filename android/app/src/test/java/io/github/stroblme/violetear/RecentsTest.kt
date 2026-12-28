package io.github.stroblme.violetear

import org.junit.Assert.assertEquals
import org.junit.Test

/** The Libraries screen lists the libraries last used first, as the desktop's recent list does. */
class RecentsTest {
    @Test
    fun `a library opened again moves to the front and the list keeps its cap`() {
        assertEquals(listOf("/b", "/a", "/c"), fronted(listOf("/a", "/b", "/c"), "/b", 10))
        assertEquals(listOf("/new", "/a"), fronted(listOf("/a", "/b"), "/new", 2))
    }
}
