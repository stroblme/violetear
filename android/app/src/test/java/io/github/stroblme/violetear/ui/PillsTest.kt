package io.github.stroblme.violetear.ui

import io.github.stroblme.violetear.Narrowed
import org.junit.Assert.assertEquals
import org.junit.Test

class PillsTest {
    @Test
    fun `a pill narrows under its own words, and joined to what was typed under the whole text`() {
        val pill = Narrowed("★ 5", "rating:5")
        assertEquals(pill, pill.joined(" "))
        assertEquals(Narrowed("rating:5 beach", "rating:5 beach"), pill.joined("beach "))
    }

    @Test
    fun `the tags used most come first, eight at most, and none leaves no group`() {
        val tags = (1..9).map { "t$it" to it }
        assertEquals((9 downTo 2).map { "t$it" }, pills(2026, tags).last().map { it.title })
        assertEquals("This year", pills(2026, emptyList()).last().last().title)
    }
}
