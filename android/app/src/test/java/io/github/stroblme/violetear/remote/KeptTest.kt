package io.github.stroblme.violetear.remote

import java.util.Base64
import javax.crypto.AEADBadTagException
import javax.crypto.KeyGenerator
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/** The password as it is kept, with a key made here in place of the Android Keystore's. */
class KeptTest {
    private fun key() = KeyGenerator.getInstance("AES").run { init(256); generateKey() }

    @Test
    fun `a password sealed comes back with its key alone and never twice as the same text`() {
        val key = key()
        val password = "pä55 wörd"
        val sealed = seal(password, key)
        assertEquals(password, unseal(sealed, key))
        assertNotEquals(sealed, seal(password, key))
        assertFalse(String(Base64.getDecoder().decode(sealed), Charsets.ISO_8859_1).contains("55"))
        assertThrows(AEADBadTagException::class.java) { unseal(sealed, key()) }
    }
}
