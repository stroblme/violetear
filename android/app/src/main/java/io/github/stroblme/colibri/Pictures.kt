package io.github.stroblme.colibri

import android.graphics.Bitmap
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.media.MediaMetadataRetriever
import android.util.LruCache
import io.github.stroblme.colibri.ffi.thumbnail
import java.io.File
import kotlin.math.max
import kotlin.math.sqrt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * The photos' pictures, which Android's own decoder makes, upright and in sRGB as it reads the
 * file's orientation and profile (docs/MOBILE_DESIGN.md says what was measured). What it cannot
 * read, a TIFF or a RAW, the core makes a thumbnail of, kept under [cache].
 */
class Pictures(private val cache: File) {
    /** The tiles the grid showed last, bounded so a long scroll holds no more than a short one. */
    private val tiles = object : LruCache<String, Bitmap>(TILE_BYTES) {
        override fun sizeOf(key: String, value: Bitmap) = value.allocationByteCount
    }

    /** A few at once leave the other cores to the screen and hold few files' pixels. */
    private val making = Dispatchers.IO.limitedParallelism(4)

    /** The tile kept of the file [key] names, of whatever size it was made at. */
    fun kept(key: String): Bitmap? = tiles[key]

    /** The picture of [file] whose short edge fills a tile [edge] wide, or `null` where Android reads none. */
    suspend fun tile(key: String, file: File, edge: Int): Bitmap? = withContext(making) {
        picture(file, edge) { width, height -> edge.toFloat() / minOf(width, height) }?.also { tiles.put(key, it) }
    }

    /** The picture of [file] fitted to a screen of [width] × [height]. */
    suspend fun fitted(file: File, width: Int, height: Int): Bitmap? = withContext(Dispatchers.IO) {
        picture(file, maxOf(width, height)) { w, h -> minOf(width.toFloat() / w, height.toFloat() / h) }
    }

    /** The picture of [file] for a zoom, as large as [SHARP_PIXELS] allow. */
    // ponytail: a 33 MP photo shows every second pixel at most. `BitmapRegionDecoder` tiles would
    // show each one, at the cost of turning and laying them out ourselves.
    suspend fun sharp(file: File): Bitmap? = withContext(Dispatchers.IO) {
        decode(file) { w, h -> sqrt(SHARP_PIXELS / (w.toFloat() * h)) }
    }

    /** [decode], or where Android reads none the first frame of a video or the core's thumbnail, about [edge] long. */
    private fun picture(file: File, edge: Int, scale: (Int, Int) -> Float): Bitmap? = decode(file, scale)
        ?: frame(file, edge)
        ?: runCatching { thumbnail(file.path, cache.path, edge.toUInt()) }.getOrNull()?.let { decode(File(it), scale) }

    /** The frame the video [file] starts from as it plays, where Android's own thumbnail is one from its middle. */
    private fun frame(file: File, edge: Int): Bitmap? = runCatching {
        MediaMetadataRetriever().use {
            it.setDataSource(file.path)
            it.getScaledFrameAtTime(0, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, edge, edge)
        }
    }.getOrNull()

    /** Decode [file] at the scale [scale] gives its upright size, never enlarged. */
    private fun decode(file: File, scale: (Int, Int) -> Float): Bitmap? = runCatching {
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
            val (width, height) = info.size.width to info.size.height
            val by = scale(width, height)
            if (by < 1f) decoder.setTargetSize(max(1, (width * by).toInt()), max(1, (height * by).toInt()))
            decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
        }
    }.getOrNull()

    private companion object {
        const val TILE_BYTES = 96 shl 20
        const val SHARP_PIXELS = 12e6f
    }
}
