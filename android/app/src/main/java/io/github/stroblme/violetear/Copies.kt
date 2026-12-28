package io.github.stroblme.violetear

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import java.io.File

/** The copies shared without their place, in the cache folder until a day has passed. */
class Copies(context: Context) {
    private val folder = File(context.cacheDir, "shared")

    /** A copy of each of [rels] that [copy] writes, under the photo's own name in a folder of its own. */
    fun make(rels: List<String>, copy: (String, File) -> Unit): List<File> {
        val batch = File(folder, "${System.currentTimeMillis()}")
        try {
            return rels.mapIndexed { at, rel ->
                File(batch, "$at/${rel.substringAfterLast('/')}").also {
                    it.parentFile?.mkdirs()
                    copy(rel, it)
                }
            }
        } catch (e: Exception) {
            batch.deleteRecursively()
            throw e
        }
    }

    /** Delete the copies of a day ago, which whoever they were shared with has read by now. */
    fun clear() = folder.listFiles().orEmpty()
        .filter { it.lastModified() < System.currentTimeMillis() - DAY }
        .forEach { it.deleteRecursively() }

    private companion object {
        const val DAY = 24 * 60 * 60 * 1000L
    }
}

/** Open Android's share sheet for [files], each handed over by a grant to read it alone. */
fun share(context: Context, files: List<File>) {
    val uris = files.map { FileProvider.getUriForFile(context, "${context.packageName}.files", it) }
    val types = files.map(::typeOf)
    val send = Intent(if (uris.size == 1) Intent.ACTION_SEND else Intent.ACTION_SEND_MULTIPLE).apply {
        // One type for all, the family's or any where they differ.
        type = types.distinct().singleOrNull()
            ?: types.map { it.substringBefore('/') }.distinct().singleOrNull()?.let { "$it/*" } ?: "*/*"
        if (uris.size == 1) putExtra(Intent.EXTRA_STREAM, uris[0]) else putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris))
        // The grant travels with the clip, and the sheet shows a preview of it.
        clipData = ClipData.newRawUri(null, uris[0]).apply { uris.drop(1).forEach { addItem(ClipData.Item(it)) } }
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    context.startActivity(Intent.createChooser(send, null))
}

/** Play the video [file] in the app the phone plays videos with. */
fun play(context: Context, file: File) {
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", file)
    context.startActivity(
        Intent(Intent.ACTION_VIEW).setDataAndType(uri, typeOf(file)).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
    )
}

private fun typeOf(file: File): String =
    MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "application/octet-stream"
