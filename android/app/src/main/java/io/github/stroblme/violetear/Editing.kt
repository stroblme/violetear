package io.github.stroblme.violetear

import android.graphics.Bitmap
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.geometry.Offset
import com.sun.jna.Native
import com.sun.jna.Pointer
import io.github.stroblme.violetear.ffi.EditState
import io.github.stroblme.violetear.ffi.PhotoEditor
import io.github.stroblme.violetear.ffi.Picture
import java.io.File
import java.nio.Buffer
import java.nio.ByteBuffer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** What the editor offers, one at a time. */
enum class Tool { Auto, Looks, Crop }

/**
 * The photo at [file] in the editor, kept by [LibraryModel] so a save outlives the screen. Its
 * adjustments are a few numbers behind a lock no render holds, so each change calls the core on
 * the main thread, in order, and only the pictures and the saves are made elsewhere.
 */
class Editing(val file: File, val editor: PhotoEditor) {
    var state: EditState by mutableStateOf(editor.state())
        private set

    /** Counts the changes, as two quarter turns leave the same [state] with another picture. */
    private var changes by mutableIntStateOf(0)
    var tool by mutableStateOf(Tool.Auto)

    /** The original shows, while a finger rests on the photo. */
    var original by mutableStateOf(false)

    /** The latest render, and whether it is of the whole photo, as the crop tool lays its rectangle over it. */
    var picture by mutableStateOf<Bitmap?>(null)
        private set
    var whole by mutableStateOf(false)
        private set

    /** The crop on [picture], which a turn moves along with it and not before. */
    var crop by mutableStateOf(state.crop)
        private set

    /**
     * Tells how [picture] frames the photo, which a crop, a turn and the crop tool change and an
     * adjustment does not. The original, shown for a moment, leaves it as it was.
     */
    // ponytail: a square photo's turn is not told in the crop tool, whose frame changes with each
    // degree of the dial and so says only which way the photo lies.
    var frame by mutableStateOf(emptyList<Any>())
        private set

    /** The photo small under each of the core's looks. */
    var looks by mutableStateOf(emptyList<Bitmap>())
        private set

    /** The question that stands, kept here as the edits outlive the screen that asks. */
    var discarding by mutableStateOf(false)
    var overwriting by mutableStateOf(false)

    var saving by mutableStateOf(false)

    /** Where the save that ended lies in the library. */
    var saved by mutableStateOf<String?>(null)

    /** The screen closed during a save, which goes on. */
    var left by mutableStateOf(false)

    val overwritable = editor.overwritable()

    /** Where the core writes a render, one at a time. */
    private val pixels = ByteBuffer.allocateDirect(editor.room().toInt())

    /** What runs [show], until the photo is let go of. */
    var shows: Job? = null

    fun change(by: PhotoEditor.() -> EditState) {
        if (saving) return
        state = editor.by()
        changes++
    }

    /** Move what a finger holds of the crop, which no picture has to be rendered for. */
    fun drag(by: Offset) {
        change { drag(by.x, by.y) }
        crop = state.crop
    }

    /** Put the crop back where the finger found it, which was the first of a pinch. */
    fun letGo() {
        change { letGo() }
        crop = state.crop
    }

    /**
     * Render each change for as long as this runs, and the looks while they are offered, or say
     * [onFail] why not. What changes during a render is taken up after it by its newest state
     * alone, as `snapshotFlow` keeps no older one.
     */
    suspend fun show(onFail: (String, Throwable) -> Unit) = coroutineScope {
        launch {
            snapshotFlow { Triple(changes, original, tool == Tool.Crop) }.collect { (_, original, whole) -> render(original, whole, onFail) }
        }
        launch {
            snapshotFlow { changes.takeIf { tool == Tool.Looks } }.filterNotNull().collect {
                withContext(Dispatchers.Default) { runCatching { editor.lookPreviews()?.map(::bitmap) } }
                    .onSuccess { looks = it ?: looks }
                    .onFailure { onFail("Cannot show the looks", it) }
            }
        }
    }

    /** Render the photo as it stands, unless [picture] shows that already. */
    suspend fun render(original: Boolean, whole: Boolean, onFail: (String, Throwable) -> Unit) {
        val crop = state.crop
        withContext(Dispatchers.Default) {
            runCatching {
                editor.render(original, whole, Pointer.nativeValue(Native.getDirectBufferPointer(pixels)).toULong())
                    ?.let { bitmap(it.width, it.height, pixels.rewind()) }
            }
        }.onSuccess {
            picture = it ?: picture
            this.whole = whole
            this.crop = if (it == null) state.crop else crop
            picture?.takeIf { !original }?.run { frame = if (whole) listOf(width > height) else listOf(width, height, this@Editing.crop) }
        }.onFailure { onFail("Cannot show the edit", it) }
    }
}

private fun bitmap(picture: Picture): Bitmap = bitmap(picture.width, picture.height, ByteBuffer.wrap(picture.rgba))

private fun bitmap(width: UInt, height: UInt, pixels: Buffer): Bitmap =
    Bitmap.createBitmap(width.toInt(), height.toInt(), Bitmap.Config.ARGB_8888).apply { copyPixelsFromBuffer(pixels) }
