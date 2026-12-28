package io.github.stroblme.violetear.content

import android.app.job.JobParameters
import android.app.job.JobService
import android.graphics.Bitmap
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.os.Process
import android.util.Log
import com.sun.jna.Pointer
import io.github.stroblme.violetear.Native
import io.github.stroblme.violetear.Recents
import io.github.stroblme.violetear.ffi.ContentModel
import io.github.stroblme.violetear.ffi.ContentPass
import io.github.stroblme.violetear.hasAllFiles
import io.github.stroblme.violetear.indexFolder
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread
import kotlin.math.max
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * Makes the photos' vectors for Search by Content in every library used before, while the phone charges
 * and lies idle. Android calls it once a [period][Content] and again after it cut one short, which goes
 * on where that ended, as each vector is kept as it is made.
 */
class IndexJob : JobService() {
    private var run: Run? = null

    override fun onStartJob(params: JobParameters): Boolean {
        Native.setUp()
        Content.load(this)
        val run = Run().also { run = it }
        CoroutineScope(Dispatchers.IO).launch {
            Content.settle()
            val model = Content.model.value
            if (model != null && hasAllFiles()) {
                // A folder that is gone, as on a card taken out, waits for its return.
                for (root in Recents(this@IndexJob).list()) if (File(root).isDirectory) run.over(root, indexFolder(this@IndexJob), model)
            }
            // A model still on its way is asked for again sooner than the next period.
            if (!run.stopped) jobFinished(params, Content.standing.value is Standing.Coming)
        }
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean {
        run?.stop()
        return true
    }
}

/** One call of the job, which can be stopped from another thread at any moment. */
private class Run {
    @Volatile var stopped = false
        private set

    @Volatile private var pass: ContentPass? = null

    fun stop() {
        stopped = true
        // One that was closed meanwhile has nothing left to stop.
        runCatching { pass?.stop() }
    }

    /** Make the vectors the photos of the library at [root] lack, until there is none left or it is stopped. */
    fun over(root: String, cache: String, model: ContentModel) = runCatching {
        val failed = AtomicReference<Throwable>()
        ContentPass(root, cache, model).use { pass ->
            this.pass = pass
            if (stopped) pass.stop()
            List(THREADS) {
                thread {
                    // On the small cores and behind whatever the screen needs.
                    Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND)
                    runCatching { look(pass) }.onFailure { failed.compareAndSet(null, it) }
                }
            }.forEach(Thread::join)
            this.pass = null
        }
        // Photos whose vectors were there already, as after they were renamed, are only told of here.
        Content.looked.update { it + 1 }
        failed.get()?.let { throw it }
        // The switch may go off, and the model with it, between two libraries too.
    }.onFailure { Log.w(Native.TAG, "Cannot index $root", it) }

    private fun look(pass: ContentPass) {
        while (true) {
            val path = pass.next() ?: return
            val photo = try {
                small(File(path))
            } catch (e: ImageDecoder.DecodeException) {
                // Anything but a file that did not read is said of its data, which stays as it is.
                if (e.error != ImageDecoder.DecodeException.SOURCE_EXCEPTION) pass.undecoded(path)
                continue
            } catch (_: IOException) {
                continue
            } catch (_: OutOfMemoryError) {
                continue
            }
            val pixels = ByteBuffer.allocateDirect(photo.byteCount)
            photo.copyPixelsToBuffer(pixels)
            val at = Pointer.nativeValue(com.sun.jna.Native.getDirectBufferPointer(pixels))
            pass.look(path, photo.width.toUInt(), photo.height.toUInt(), at.toULong(), photo.byteCount.toULong())
            photo.recycle()
            Content.looked.update { it + 1 }
        }
    }

    private companion object {
        /** As the desktop's pass has, and as many as a phone has small cores. */
        const val THREADS = 4
    }
}

/** How long the picture is that the core is handed, at least where the photo is. */
private const val EDGE = 512

/**
 * The photo [file] as the core looks at it, upright in sRGB and not multiplied by its alpha. It throws
 * what the decoder does, so a photo it refuses is told from one it could not read.
 */
internal fun small(file: File): Bitmap = ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
    // Android refuses to scale such pixels to a size of one's own.
    decoder.setTargetSampleSize(max(1, Integer.highestOneBit(max(info.size.width, info.size.height) / EDGE)))
    decoder.isUnpremultipliedRequired = true
    decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
}.let { if (it.config == Bitmap.Config.ARGB_8888) it else it.copy(Bitmap.Config.ARGB_8888, false) }
