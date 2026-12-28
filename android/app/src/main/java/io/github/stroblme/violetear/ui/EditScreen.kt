package io.github.stroblme.violetear.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import io.github.stroblme.violetear.Editing
import io.github.stroblme.violetear.LibraryModel
import io.github.stroblme.violetear.R
import io.github.stroblme.violetear.Tool
import io.github.stroblme.violetear.ffi.aspects
import io.github.stroblme.violetear.ffi.looks

/**
 * The photo of [editing] on black over one tool at a time, saved as a copy or over the original, whose
 * clip is lost where it [moves]. What a save leaves is told to [onSaved] by its path in the library.
 */
@Composable
fun EditScreen(model: LibraryModel, editing: Editing, moves: Boolean, onSaved: (String) -> Unit) {
    BackHandler { if (editing.state.unsaved && !editing.saving) editing.discarding = true else model.leave(editing) }
    BlackScreen(bars = true)
    LaunchedEffect(editing.saved) { editing.saved?.let(onSaved) }

    VioletearTheme(dark = true) {
        Surface(color = Color.Black, contentColor = MaterialTheme.colorScheme.onSurface) {
            Column(Modifier.fillMaxSize().systemBarsPadding()) {
                EditedPhoto(editing, Modifier.weight(1f))
                // The room is the tallest tool's, so the photo keeps its place from one to the next.
                Box(Modifier.fillMaxWidth().heightIn(min = 112.dp), contentAlignment = Alignment.Center) {
                    AnimatedContent(
                        editing.tool.takeIf { !editing.saving },
                        transitionSpec = { fadeIn(moves()) togetherWith fadeOut(moves()) using null },
                        contentAlignment = Alignment.Center,
                    ) {
                        when (it) {
                            null -> Saving(editing.file.name)
                            Tool.Auto -> Auto(editing)
                            Tool.Looks -> Looks(editing)
                            Tool.Crop -> CropControls(editing)
                        }
                    }
                }
                Tools(editing, onCopy = { model.save(editing, over = false) }, onOverwrite = { editing.overwriting = true })
            }
        }
    }
    if (editing.discarding) {
        Question("Discard the edits?", null, "Discard", { editing.discarding = false }) { model.leave(editing) }
    }
    if (editing.overwriting) {
        Question(
            "Overwrite the original?",
            if (moves) "This cannot be undone, and its clip will be lost." else "This cannot be undone.",
            "Overwrite",
            { editing.overwriting = false },
        ) { model.save(editing, over = true) }
    }
}

@Composable
fun Question(title: String, text: String?, yes: String, onDone: () -> Unit, onYes: () -> Unit) = AlertDialog(
    onDismissRequest = onDone,
    title = { Text(title) },
    text = text?.let { { Text(it) } },
    confirmButton = {
        TextButton({
            onDone()
            onYes()
        }) { Text(yes) }
    },
    dismissButton = { TextButton(onDone) { Text("Cancel") } },
)

@Composable
private fun Saving(name: String) = Column(Modifier.padding(horizontal = Gutter), Arrangement.spacedBy(8.dp)) {
    Caption("Saving $name…")
    LinearProgressIndicator(Modifier.fillMaxWidth())
}

/** Undo and Redo, the tools to choose from and Save, at the foot of the screen. */
@Composable
private fun Tools(editing: Editing, onCopy: () -> Unit, onOverwrite: () -> Unit) =
    Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        val state = editing.state
        val idle = !editing.saving
        Action(R.drawable.ic_undo, "Undo", enabled = idle && state.canUndo) { editing.change { undo() } }
        Action(R.drawable.ic_redo, "Redo", enabled = idle && state.canRedo) { editing.change { redo() } }
        // They scroll where a large font leaves them no room.
        Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()), Arrangement.Center) {
            for (tool in Tool.entries) Word(tool.name, tool == editing.tool, Role.Tab, idle) { editing.tool = tool }
        }
        var asking by remember { mutableStateOf(false) }
        Box {
            TextButton({ asking = true }, enabled = idle && state.unsaved) { Text("Save") }
            DropdownMenu(asking, onDismissRequest = { asking = false }) {
                DropdownMenuItem(text = { Text("Save a copy") }, onClick = {
                    asking = false
                    onCopy()
                })
                if (editing.overwritable) {
                    DropdownMenuItem(text = { Text("Overwrite the original…") }, onClick = {
                        asking = false
                        onOverwrite()
                    })
                }
            }
        }
    }

@Composable
private fun Auto(editing: Editing) = Row(Modifier.horizontalScroll(rememberScrollState()), Arrangement.spacedBy(8.dp)) {
    Word("Auto Exposure", editing.state.autoExposure, Role.Switch) { editing.change { auto(false) } }
    Word("Auto White Balance", editing.state.autoWhiteBalance, Role.Switch) { editing.change { auto(true) } }
}

/** The looks as they would leave this photo, the one it holds framed in the accent. */
@Composable
private fun Looks(editing: Editing) =
    Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp)) {
        val names = remember { looks() }
        names.forEachIndexed { at, name ->
            val on = editing.state.looks[at]
            Column(
                Modifier.clip(MaterialTheme.shapes.small)
                    .toggleable(on, role = Role.Switch) { editing.change { look(at.toUInt()) } }
                    .padding(4.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                val frame = if (on) Modifier.border(2.dp, MaterialTheme.colorScheme.primary, MaterialTheme.shapes.extraSmall) else Modifier
                Box(Modifier.size(72.dp).clip(MaterialTheme.shapes.extraSmall).then(frame)) {
                    editing.looks.getOrNull(at)?.let { picture ->
                        Image(
                            remember(picture) { picture.asImageBitmap() },
                            contentDescription = null,
                            Modifier.fillMaxSize(),
                            contentScale = ContentScale.Crop,
                        )
                    }
                }
                Text(
                    name,
                    Modifier.padding(top = 4.dp),
                    color = if (on) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.labelMedium,
                )
            }
        }
    }

/** The straighten dial over the quarter turns, the mirrors and the aspects. */
@Composable
private fun CropControls(editing: Editing) = Column {
    Dial(editing.state.straighten, onTurn = { editing.change { straighten(it) } }, onStop = { editing.change { lift() } })
    Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Action(R.drawable.ic_rotate_left, "Rotate left") { editing.change { turn(false) } }
        Action(R.drawable.ic_rotate_right, "Rotate right") { editing.change { turn(true) } }
        Action(R.drawable.ic_flip_horizontal, "Flip horizontally") { editing.change { mirror(true) } }
        Action(R.drawable.ic_flip_vertical, "Flip vertically") { editing.change { mirror(false) } }
        val names = remember { aspects() }
        names.forEachIndexed { at, name ->
            Word(name, at == editing.state.aspect.toInt(), Role.RadioButton) { editing.change { aspect(at.toUInt()) } }
        }
    }
}

/** A word a tap switches, on the accent while it is [on]. */
@Composable
private fun Word(text: String, on: Boolean, role: Role, enabled: Boolean = true, onClick: () -> Unit) {
    val accent = MaterialTheme.colorScheme.primary
    Box(
        Modifier.heightIn(min = 48.dp)
            .clip(MaterialTheme.shapes.extraLarge)
            .toggleable(on, enabled, role) { onClick() }
            .padding(vertical = 4.dp)
            .background(if (on) accent.copy(alpha = 0.2f) else Color.Transparent, MaterialTheme.shapes.extraLarge)
            .padding(horizontal = 12.dp, vertical = 10.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(text, color = if (on) accent else MaterialTheme.colorScheme.onSurface, style = MaterialTheme.typography.labelLarge, maxLines = 1)
    }
}
