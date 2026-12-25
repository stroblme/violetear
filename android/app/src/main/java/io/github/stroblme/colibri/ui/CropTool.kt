package io.github.stroblme.colibri.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitTouchSlopOrCancellation
import androidx.compose.foundation.gestures.drag
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.center
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.Editing
import java.util.Locale
import kotlin.math.abs
import kotlin.math.roundToInt

/** How far to each side of the crop's edges a finger takes them, 48 dp in all. */
private val Reach = 24.dp

/**
 * The photo of [editing] as it stands, or the original while a finger rests on it, zoomed as in
 * Photo until it is framed anew. The crop tool shows all of it under the crop, with room at its
 * edges for the finger.
 */
@Composable
fun EditedPhoto(editing: Editing, modifier: Modifier) = BoxWithConstraints(modifier.fillMaxWidth().clipToBounds()) {
    val picture = editing.picture ?: return@BoxWithConstraints
    val screen = Size(constraints.maxWidth.toFloat(), constraints.maxHeight.toFloat())
    val reach = with(LocalDensity.current) { Reach.toPx() }
    val room = if (editing.whole) 2 * reach else 0f
    val size = Size(picture.width.toFloat(), picture.height.toFloat()).fitting(Size(screen.width - room, screen.height - room))
    val shown by rememberUpdatedState(size)
    val zoom = remember(editing.frame) { mutableStateOf(Zoom()) }
    // The crop lies over the zoom and not in it, so a finger finds as much of its handles and its lines stay thin.
    val (scale, offset) = if (editing.whole) zoom.value else Zoom()
    val photo = Rect(screen.center + offset - size.center * scale, size * scale)
    val now by rememberUpdatedState(photo)
    val crop = editing.crop
    val box = Rect(
        photo.left + crop.left * photo.width,
        photo.top + crop.top * photo.height,
        photo.left + crop.right * photo.width,
        photo.top + crop.bottom * photo.height,
    )
    val crops = editing.whole && !editing.original
    Image(
        remember(picture) { picture.asImageBitmap() },
        contentDescription = editing.file.name,
        Modifier.fillMaxSize()
            .then(if (crops) handles(box, reach) else Modifier)
            .pointerInput(editing) { touched(editing, reach) { now } }
            // One finger is the crop's.
            .zooms(editing.frame, zoom, { shown }, rim = room / 2, free = { !editing.whole && !editing.original })
            .zoomed(zoom)
            .padding(if (editing.whole) Reach else 0.dp),
    )
    if (crops) {
        // The photo's own aspect or a named one is dragged by its corners alone.
        val free = editing.state.aspect == 0u
        Canvas(Modifier.fillMaxSize()) { crop(photo, box, free) }
    }
    if (editing.original) {
        Text("Original", Modifier.align(Alignment.TopCenter).padding(8.dp), style = MaterialTheme.typography.labelLarge)
    }
}

/**
 * The back gesture leaves the crop's handles at the screen's sides to the finger, each its own
 * square, since Android leaves out 200 dp of an edge at most.
 */
private fun handles(box: Rect, reach: Float): Modifier {
    val squares = listOf(box.left, box.right).flatMap { x -> listOf(box.top, box.center.y, box.bottom).map { Rect(Offset(x, it), reach) } }
    return squares.fold(Modifier as Modifier) { all, square -> all.systemGestureExclusion { square } }
}

/** A finger that rests shows the original until it lifts, and one that moves first drags what it took of the crop. */
private suspend fun PointerInputScope.touched(editing: Editing, reach: Float, photo: () -> Rect) = awaitEachGesture {
    val down = awaitFirstDown()
    val at = down.position - photo().topLeft
    val held = editing.whole && !editing.saving && editing.editor.grab(at.x, at.y, photo().width, photo().height, reach)
    var by = Offset.Zero
    var rests = true
    val moved = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
        awaitTouchSlopOrCancellation(down.id) { change, over ->
            change.consume()
            by = over
        }.also { rests = false }
    }
    if (rests) {
        editing.original = true
        try {
            do {
                val event = awaitPointerEvent()
                event.changes.forEach { it.consume() }
            } while (event.changes.any { it.pressed })
        } finally {
            editing.original = false
        }
    } else if (moved != null && held) {
        editing.drag(by)
        drag(moved.id) {
            by += it.positionChange()
            it.consume()
            editing.drag(by)
        }
    }
    editing.change { lift() }
}

/** The crop [box] over the dimmed rest of the [photo], with its thirds and its handles, those on its sides while it is [free]. */
private fun DrawScope.crop(photo: Rect, box: Rect, free: Boolean) {
    clipRect(box.left, box.top, box.right, box.bottom, ClipOp.Difference) {
        drawRect(Color.Black.copy(alpha = 0.6f), photo.topLeft, photo.size)
    }
    val faint = Color.White.copy(alpha = 0.45f)
    for (third in 1..2) {
        val (x, y) = box.left + box.width * third / 3 to box.top + box.height * third / 3
        drawLine(faint, Offset(x, box.top), Offset(x, box.bottom), 1.dp.toPx())
        drawLine(faint, Offset(box.left, y), Offset(box.right, y), 1.dp.toPx())
    }
    drawRect(Color.White, box.topLeft, box.size, style = Stroke(1.dp.toPx()))
    val (long, thick) = 20.dp.toPx() to 4.dp.toPx()
    val (middle, half) = box.center to long / 2
    fun bar(from: Offset, to: Offset) = drawLine(Color.White, from, to, thick)
    for ((x, inward) in listOf(box.left to long, box.right to -long)) {
        for ((y, down) in listOf(box.top to long, box.bottom to -long)) {
            bar(Offset(x - thick / 2 * inward / long, y), Offset(x + inward, y))
            bar(Offset(x, y), Offset(x, y + down))
        }
        if (free) bar(Offset(x, middle.y - half), Offset(x, middle.y + half))
    }
    if (free) for (y in listOf(box.top, box.bottom)) bar(Offset(middle.x - half, y), Offset(middle.x + half, y))
}

/** How wide a degree is on the dial. */
private val Degree = 10.dp

/** A ruler of degrees under a mark, which a finger moves to straighten the photo by [degrees] clockwise. */
@Composable
fun Dial(degrees: Float, onTurn: (Float) -> Unit, onStop: () -> Unit) {
    val now by rememberUpdatedState(degrees)
    val wide = with(LocalDensity.current) { Degree.toPx() }
    // Where the finger moved it, which zero holds on to for a moment.
    var turned by remember { mutableFloatStateOf(0f) }
    val drag = rememberDraggableState { by ->
        turned = (turned - by / wide).coerceIn(-MOST, MOST)
        onTurn(snapped(turned))
    }
    val said = degrees(degrees)
    Column(
        Modifier.fillMaxWidth()
            .semantics {
                contentDescription = "Straighten"
                stateDescription = said
                // A step of a screen reader is a degree.
                progressBarRangeInfo = ProgressBarRangeInfo(now, -MOST..MOST, steps = 89)
                setProgress {
                    onTurn(snapped(it))
                    onStop()
                    true
                }
            }
            .draggable(drag, Orientation.Horizontal, onDragStarted = { turned = now }, onDragStopped = { onStop() })
            .padding(vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(said, textAlign = TextAlign.Center, style = MaterialTheme.typography.labelLarge)
        val (ink, faint, accent) = MaterialTheme.colorScheme.run { Triple(onSurface, outline, primary) }
        Canvas(Modifier.fillMaxWidth().height(28.dp)) {
            val middle = size.width / 2
            for (degree in -MOST.toInt()..MOST.toInt()) {
                val x = middle + (degree - degrees) * wide
                if (x < 0 || x > size.width) continue
                val (high, color) = when {
                    degree == 0 -> 20.dp to ink
                    degree % 5 == 0 -> 16.dp to ink
                    else -> 8.dp to faint
                }
                drawLine(color, Offset(x, size.height - high.toPx()), Offset(x, size.height), 1.dp.toPx())
            }
            drawLine(accent, Offset(middle, 0f), Offset(middle, size.height), 2.dp.toPx())
        }
    }
}

/** How far the dial turns either way, and how near to zero it snaps there. */
private const val MOST = 45f
private const val SNAP = 0.5f

/** [turned] in tenths of a degree, and zero close to it. */
internal fun snapped(turned: Float): Float =
    if (abs(turned) < SNAP) 0f else (turned.coerceIn(-MOST, MOST) * 10).roundToInt() / 10f

private fun degrees(of: Float): String = if (of == 0f) "0°" else "%+.1f°".format(Locale.getDefault(), of)
