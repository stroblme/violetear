package io.github.stroblme.colibri

import android.content.ContentValues
import android.content.Context
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.ext.SdkExtensions
import android.provider.MediaStore
import java.io.File
import java.io.IOException
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine

/**
 * Android's own trash, which keeps a file for 30 days under a hidden name the core's walk passes
 * over, until the Files or the Photos app puts it back.
 *
 * With access to all files the app trashes any file itself, one in a folder hidden from galleries
 * and a RAW Android takes for no picture too, where `MediaStore.createTrashRequest` asks for each
 * and takes media alone. Android therefore asks nothing, and the app asks first.
 *
 * A photo's sidecar stays where it is, so a photo restored by any app has its rating again. It is
 * written down, and [sweep] sends it to the trash too once its photo is gone from there for good.
 */
class Trash(private val context: Context) {
    private val prefs = context.getSharedPreferences("trash", Context.MODE_PRIVATE)

    /** Move [photo] to the trash and write down the [sidecars] it leaves. */
    suspend fun put(photo: File, sidecars: List<File>) {
        val trashed = move(photo)
        // One the app cannot see there would read as gone at once, so its sidecar just stays.
        if (trashed?.exists() == true) edit { it + sidecars.map { sidecar -> Left(photo, trashed, sidecar) } }
    }

    /** Send each sidecar whose photo has left the trash for good after it, and forget those whose photo is back. */
    suspend fun sweep() {
        for (left in edit { it }) {
            val (photo, trashed, sidecar) = left
            val folder = photo.parentFile?.isDirectory == true
            when (fate(folder, photo.exists(), sidecar.exists(), trashed.exists())) {
                Fate.WAITS -> continue
                Fate.FORGOTTEN -> {}
                Fate.FOLLOWS -> if (runCatching { move(sidecar) }.isFailure) continue
            }
            edit { it - left }
        }
    }

    /** Move [file] to the trash, answering where it lies there. */
    private suspend fun move(file: File): File? {
        // Named for apps with access to all files, from Android 17 and in its updates to older ones.
        if (Build.VERSION.SDK_INT >= 37 || SdkExtensions.getExtensionVersion(Build.VERSION_CODES.S) >= 22) {
            return File(MediaStore.trashFile(context.contentResolver, file.path))
        }
        val uri = suspendCancellableCoroutine<Uri?> { found ->
            // The row MediaStore has of the file, or one made now for a file it has not met yet.
            MediaScannerConnection.scanFile(context, arrayOf(file.path), null) { _, uri -> found.resume(uri) }
        } ?: throw IOException("Android does not know ${file.path}")
        val trashed = ContentValues().apply { put(MediaStore.MediaColumns.IS_TRASHED, 1) }
        if (context.contentResolver.update(uri, trashed, null) != 1 || file.exists()) {
            throw IOException("Android left ${file.path} where it is")
        }
        // `.trashed-<when it expires>-<name>` beside where it was, the last of that name.
        return file.parentFile?.listFiles { _, name ->
            name.startsWith(".trashed-") && name.removePrefix(".trashed-").substringAfter('-') == file.name
        }?.maxByOrNull { it.name }
    }

    private data class Left(val photo: File, val trashed: File, val sidecar: File)

    /** What is written down, as [change] leaves it. */
    @Synchronized
    private fun edit(change: (Set<Left>) -> Set<Left>): Set<Left> {
        val lines = prefs.getStringSet(KEY, emptySet()).orEmpty()
        val now = lines.mapTo(HashSet()) { line -> line.split('\n').map(::File).let { (photo, trashed, sidecar) -> Left(photo, trashed, sidecar) } }
        val next = change(now)
        if (next != now) prefs.edit().putStringSet(KEY, next.mapTo(HashSet()) { "${it.photo}\n${it.trashed}\n${it.sidecar}" }).apply()
        return next
    }

    private companion object {
        const val KEY = "left"
    }
}

/** What becomes of a sidecar left by a photo that went to the trash. */
internal enum class Fate { WAITS, FORGOTTEN, FOLLOWS }

/** The [Fate] of a sidecar by which of these are there, its [folder] gone meaning a card taken out. */
internal fun fate(folder: Boolean, photo: Boolean, sidecar: Boolean, trashed: Boolean): Fate = when {
    !folder -> Fate.WAITS
    photo || !sidecar -> Fate.FORGOTTEN
    trashed -> Fate.WAITS
    else -> Fate.FOLLOWS
}
