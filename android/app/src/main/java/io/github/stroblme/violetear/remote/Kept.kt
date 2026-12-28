package io.github.stroblme.violetear.remote

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyStore
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * The one camera remembered, as the [user] it was logged in to as. Its key is trusted under [name],
 * the address it was first reached at, and [address] is where it answered last.
 */
data class Kept(val name: String, val address: String, val model: String, val user: String)

/** What the app keeps of a camera once it was logged in to, until it is forgotten. */
internal class Store(context: Context) {
    private val prefs = context.getSharedPreferences("remote", Context.MODE_PRIVATE)

    fun camera(): Kept? = text("name")?.let { Kept(it, text("address").orEmpty(), text("model").orEmpty(), text("user").orEmpty()) }

    /** The keys trusted, as a known-hosts text. */
    fun known(): String = text("known").orEmpty()

    /** The camera's password, `null` where none is kept or its key is gone. */
    fun password(): String? = text("password")?.let { runCatching { unseal(it, key()) }.getOrNull() }

    /** Keep [camera] with the keys trusted, [known], in place of the one before, and its [password] unless that is `null`. */
    fun keep(camera: Kept, known: String, password: String?) = prefs.edit().clear()
        .putString("name", camera.name).putString("address", camera.address)
        .putString("model", camera.model).putString("user", camera.user)
        .putString("known", known).putString("password", password?.let { seal(it, key()) })
        .apply()

    fun forget() {
        prefs.edit().clear().apply()
        keys().deleteEntry(KEY)
    }

    private fun text(key: String): String? = prefs.getString(key, null)
}

private const val KEY = "camera"
private const val STORE = "AndroidKeyStore"
private const val AES = "AES/GCM/NoPadding"

private fun keys(): KeyStore = KeyStore.getInstance(STORE).apply { load(null) }

/** The key passwords are encrypted with, which never leaves the Android Keystore, made at its first use. */
private fun key(): SecretKey = keys().getKey(KEY, null) as SecretKey? ?: KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE).run {
    init(
        KeyGenParameterSpec.Builder(KEY, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build(),
    )
    generateKey()
}

/** [text] encrypted with [key], behind the nonce the cipher made for it. */
internal fun seal(text: String, key: SecretKey): String {
    val cipher = Cipher.getInstance(AES).apply { init(Cipher.ENCRYPT_MODE, key) }
    return Base64.getEncoder().encodeToString(cipher.iv + cipher.doFinal(text.toByteArray()))
}

/** What [seal] made [sealed] of with the same [key], which throws for another one and for a text that was changed. */
internal fun unseal(sealed: String, key: SecretKey): String {
    val bytes = Base64.getDecoder().decode(sealed)
    val cipher = Cipher.getInstance(AES).apply { init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes, 0, NONCE)) }
    return String(cipher.doFinal(bytes, NONCE, bytes.size - NONCE))
}

/** The bytes of a nonce of GCM's. */
private const val NONCE = 12
