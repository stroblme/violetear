package io.github.stroblme.colibri

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapRegionDecoder
import android.graphics.Canvas
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.graphics.Paint
import android.media.ExifInterface
import android.media.MediaMetadataRetriever
import android.os.ParcelFileDescriptor
import android.util.LruCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import io.github.stroblme.colibri.ffi.thumbnail
import java.io.File
import kotlin.math.ceil
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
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

    /** The picture of [file] for a zoom, as large as [SHARP_PIXELS] allow, where Android reads no [Parts] of it. */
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

/** The [picture] of the part of a photo that takes [at] of it, in fractions of the photo as it lies upright. */
class Part(val picture: Bitmap, val at: Rect = Rect(0f, 0f, 1f, 1f))

/** The photo [file], of which Android decodes a part without the rest. It throws for a format that has to be read whole. */
class Parts(file: File) : AutoCloseable {
    private val decoder = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use { BitmapRegionDecoder.newInstance(it) }

    /** A part comes as the file holds it, and not upright as from `ImageDecoder`. */
    private val orientation = turn(file)

    /** The photo's size, upright. */
    val size = decoder.run { if (orientation < ExifInterface.ORIENTATION_TRANSPOSE) Size(width.toFloat(), height.toFloat()) else Size(height.toFloat(), width.toFloat()) }

    /** The part that takes [at] of the photo for a screen that shows each of its pixels [scale] wide, no larger than it shows there. */
    fun part(at: Rect, scale: Float): Part {
        val (width, height) = decoder.width.toFloat() to decoder.height.toFloat()
        // Every so many pixels of a row and of a column, a power of two, still one for each of the screen's.
        val every = Integer.highestOneBit(max(1, (1 / scale).toInt()))
        val asked = at.turned(back(orientation))
        val left = (asked.left * width).toInt() / every * every
        val top = (asked.top * height).toInt() / every * every
        val right = min(decoder.width, ceil(asked.right * width / every).toInt() * every)
        val bottom = min(decoder.height, ceil(asked.bottom * height / every).toInt() * every)
        val options = BitmapFactory.Options().apply {
            inSampleSize = every
            inPreferredColorSpace = ColorSpace.get(ColorSpace.Named.SRGB)
        }
        val read = decoder.decodeRegion(android.graphics.Rect(left, top, right, bottom), options)
        val stored = Rect(left / width, top / height, (left + read.width * every) / width, (top + read.height * every) / height)
        val lies = stored.turned(orientation)
        val by = min(1f, scale)
        val picture = Bitmap.createBitmap(
            max(1, (lies.width * size.width * by).roundToInt()),
            max(1, (lies.height * size.height * by).roundToInt()),
            Bitmap.Config.ARGB_8888,
            false,
        )
        // Three corners as the file holds them, and where each lies in the picture.
        val corners = listOf(stored.topLeft, stored.topRight, stored.bottomLeft).map { it.turned(orientation) - lies.topLeft }
        val turn = Matrix().apply {
            setPolyToPoly(
                floatArrayOf(0f, 0f, read.width.toFloat(), 0f, 0f, read.height.toFloat()), 0,
                corners.flatMap { listOf(it.x / lies.width * picture.width, it.y / lies.height * picture.height) }.toFloatArray(), 0,
                3,
            )
        }
        Canvas(picture).drawBitmap(read, turn, Paint(Paint.FILTER_BITMAP_FLAG))
        read.recycle()
        // In the memory it is drawn from, so it is held once and no frame waits for its upload.
        return Part(picture.copy(Bitmap.Config.HARDWARE, false)?.also { picture.recycle() } ?: picture, lies)
    }

    override fun close() = decoder.recycle()
}

/** The EXIF orientation `ImageDecoder` turns [file] by. It never turns a PNG, and a HEIC only as its container says. */
private fun turn(file: File): Int {
    val header = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(file.path, header)
    return when (header.outMimeType) {
        "image/png" -> ExifInterface.ORIENTATION_NORMAL
        "image/heif" -> MediaMetadataRetriever().use {
            it.setDataSource(file.path)
            when (it.extractMetadata(MediaMetadataRetriever.METADATA_KEY_IMAGE_ROTATION)) {
                "90" -> ExifInterface.ORIENTATION_ROTATE_90
                "180" -> ExifInterface.ORIENTATION_ROTATE_180
                "270" -> ExifInterface.ORIENTATION_ROTATE_270
                else -> ExifInterface.ORIENTATION_NORMAL
            }
        }
        else -> ExifInterface(file).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)
    }
}

/** Where a place in a photo as its file holds it lies upright, both in fractions of its size, by its EXIF [orientation]. */
internal fun Offset.turned(orientation: Int): Offset = when (orientation) {
    ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> Offset(1 - x, y)
    ExifInterface.ORIENTATION_ROTATE_180 -> Offset(1 - x, 1 - y)
    ExifInterface.ORIENTATION_FLIP_VERTICAL -> Offset(x, 1 - y)
    ExifInterface.ORIENTATION_TRANSPOSE -> Offset(y, x)
    ExifInterface.ORIENTATION_ROTATE_90 -> Offset(1 - y, x)
    ExifInterface.ORIENTATION_TRANSVERSE -> Offset(1 - y, 1 - x)
    ExifInterface.ORIENTATION_ROTATE_270 -> Offset(y, 1 - x)
    else -> this
}

internal fun Rect.turned(orientation: Int): Rect {
    val (a, b) = topLeft.turned(orientation) to bottomRight.turned(orientation)
    return Rect(min(a.x, b.x), min(a.y, b.y), max(a.x, b.x), max(a.y, b.y))
}

/** The orientation that turns a photo of [orientation] back to how its file holds it. */
internal fun back(orientation: Int): Int = when (orientation) {
    ExifInterface.ORIENTATION_ROTATE_90 -> ExifInterface.ORIENTATION_ROTATE_270
    ExifInterface.ORIENTATION_ROTATE_270 -> ExifInterface.ORIENTATION_ROTATE_90
    else -> orientation
}
