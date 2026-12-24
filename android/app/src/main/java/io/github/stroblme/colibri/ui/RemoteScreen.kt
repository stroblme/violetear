package io.github.stroblme.colibri.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.keepScreenOn
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toIntSize
import androidx.compose.ui.unit.toSize
import androidx.lifecycle.compose.LifecycleStartEffect
import io.github.stroblme.colibri.LibraryModel
import io.github.stroblme.colibri.Pictures
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.ffi.Setting
import io.github.stroblme.colibri.photos
import io.github.stroblme.colibri.remote.Link
import io.github.stroblme.colibri.remote.Live
import io.github.stroblme.colibri.remote.Pick
import io.github.stroblme.colibri.remote.Remote
import io.github.stroblme.colibri.remote.RemoteService
import io.github.stroblme.colibri.remote.RemoteState
import java.io.File

/**
 * The camera controlled from the phone, or the way to connect it, whose shots land in the library at
 * [root]. [onOpen] opens one of them by its path in there, and [onEnd] lets go of the camera.
 */
@Composable
fun RemoteScreen(root: String, model: LibraryModel, snackbar: SnackbarHostState, onOpen: (String) -> Unit, onEnd: () -> Unit, onClose: () -> Unit) {
    val context = LocalContext.current
    remember { Remote.load(context) }
    val state by Remote.state.collectAsState()
    LifecycleStartEffect(Unit) {
        Remote.front = true
        RemoteService.clear(context)
        onStopOrDispose { Remote.front = false }
    }
    // The card's photos take the live view's place, after a camera that went away and came back too.
    var card by rememberSaveable { mutableStateOf(false) }
    when {
        state.link != Link.Up -> ConnectScreen(state, root, snackbar, onClose)
        card -> CardScreen(state, model, snackbar, onClose = { card = false })
        else -> LiveScreen(state, root, model.pictures, snackbar, onOpen, onCard = { card = true }, onEnd, onClose)
    }
    if (state.forgetting) {
        // The photos that wait to be saved outlive the camera.
        val (title, text, yes) = remember { state.copy(waiting = null).lost() }
        Question(title, text, yes, Remote::asked) { Remote.forget(sure = true) }
    }
}

/** The live view over the settings and the shutter, or beside the shutter where the screen is wide. */
@Composable
private fun LiveScreen(
    state: RemoteState,
    root: String,
    pictures: Pictures,
    snackbar: SnackbarHostState,
    onOpen: (String) -> Unit,
    onCard: () -> Unit,
    onEnd: () -> Unit,
    onClose: () -> Unit,
) {
    // The session goes on, as its notification says.
    BackHandler(onBack = onClose)
    BlackScreen(bars = true)
    // Fetched only while it is in front.
    LifecycleStartEffect(Unit) {
        Remote.live(true)
        onStopOrDispose { Remote.live(false) }
    }
    LaunchedEffect(Unit) { Remote.show() }
    val shutter = @Composable { Shutter { Remote.shoot() } }
    val newest = @Composable { Newest(state.newest, root, pictures, onOpen) }
    val card = @Composable { Box(Modifier.size(56.dp), Alignment.Center) { Action(R.drawable.ic_card, "Photos on the camera's card", onClick = onCard) } }
    ColibriTheme(dark = true) {
        Surface(color = Color.Black, contentColor = MaterialTheme.colorScheme.onSurface) {
            BoxWithConstraints(Modifier.fillMaxSize().keepScreenOn().safeDrawingPadding()) {
                if (maxWidth > maxHeight) {
                    Row {
                        Column(Modifier.weight(1f)) {
                            Finder(state, snackbar, Modifier.weight(1f))
                            Strip(state)
                        }
                        Column(Modifier.width(112.dp).fillMaxHeight().padding(vertical = 8.dp), Arrangement.SpaceBetween, Alignment.CenterHorizontally) {
                            Disconnect(onEnd)
                            card()
                            shutter()
                            newest()
                        }
                    }
                } else {
                    Column {
                        Row(Modifier.fillMaxWidth().padding(start = Gutter, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                state.camera?.model.orEmpty(),
                                Modifier.weight(1f),
                                style = MaterialTheme.typography.titleMedium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Disconnect(onEnd)
                        }
                        Finder(state, snackbar, Modifier.weight(1f))
                        Strip(state)
                        Box(Modifier.fillMaxWidth().padding(horizontal = Gutter, vertical = 16.dp), contentAlignment = Alignment.Center) {
                            Box(Modifier.align(Alignment.CenterStart)) { newest() }
                            shutter()
                            Box(Modifier.align(Alignment.CenterEnd)) { card() }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun Disconnect(onEnd: () -> Unit) = TextButton(onEnd, Modifier.heightIn(min = 48.dp)) { Text("Disconnect", maxLines = 1) }

/** The live view, which a tap focuses at, with what is said of it laid over it so that it never moves. */
@Composable
private fun Finder(state: RemoteState, snackbar: SnackbarHostState, modifier: Modifier) = Box(modifier.fillMaxWidth()) {
    Canvas(
        Modifier.fillMaxSize()
            .semantics { contentDescription = "Live view" }
            .pointerInput(Unit) {
                detectTapGestures { tap ->
                    val shown = Remote.live?.image?.run { Size(width.toFloat(), height.toFloat()) }?.fitting(size.toSize()) ?: return@detectTapGestures
                    val at = tap - corner(size.toSize(), shown)
                    val (x, y) = at.x / shown.width to at.y / shown.height
                    // The bars beside it are none of the picture.
                    if (x in 0f..1f && y in 0f..1f) Remote.focusAt(Offset(x, y))
                }
            },
    ) { Remote.live?.let { picture(it) } }
    if (Remote.live == null) Caption("No live view yet", Modifier.align(Alignment.Center))
    if (state.holds) {
        Box(Modifier.align(Alignment.BottomEnd).padding(8.dp).background(Shade, CircleShape)) {
            Action(R.drawable.ic_close, "Let the camera choose the focus") { Remote.cancelPoint() }
        }
    }
    Waiting(state, Modifier.align(Alignment.TopCenter))
    SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter))
}

/** The corner of a picture that takes [shown] in the middle of [area]. */
internal fun corner(area: Size, shown: Size) = Offset((area.width - shown.width) / 2, (area.height - shown.height) / 2)

/** Draw [live] with the camera's AF frames over it, their lines as thick whatever its size, with a dark edge that reads on any scene. */
private fun DrawScope.picture(live: Live) {
    val shown = Size(live.image.width.toFloat(), live.image.height.toFloat()).fitting(size)
    val corner = corner(size, shown)
    drawImage(live.image, dstOffset = IntOffset(corner.x.toInt(), corner.y.toInt()), dstSize = shown.toIntSize())
    for (frame in live.af) {
        val box = Size((frame.width * shown.width).toFloat(), (frame.height * shown.height).toFloat())
        val at = corner + Offset((frame.x * shown.width).toFloat() - box.width / 2, (frame.y * shown.height).toFloat() - box.height / 2)
        drawRect(Color.Black.copy(alpha = 0.55f), at, box, style = Stroke(4.dp.toPx()))
        drawRect(if (live.focused) FOCUSED else Color.White, at, box, style = Stroke(2.dp.toPx()))
    }
}

/** The desktop's green of an AF frame that found focus. */
private val FOCUSED = Color(0.2f, 0.9f, 0.35f)

/** The photos that could not be saved and why, with a way to try them again. */
@Composable
fun Waiting(state: RemoteState, modifier: Modifier = Modifier) {
    val waiting = state.waiting ?: return
    Row(
        modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface.copy(alpha = 0.8f)).padding(start = Gutter, end = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
            Text("${photos(waiting.shots.toInt())} not saved yet", style = MaterialTheme.typography.titleMedium)
            val full = if (waiting.full) ". The camera keeps further ones until then" else ""
            Text(waiting.why + full, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
        }
        TextButton({ Remote.tryAgain() }, Modifier.heightIn(min = 48.dp)) { Text("Try again") }
    }
}

@Composable
private fun Shutter(onClick: () -> Unit) = Box(
    Modifier.size(80.dp).clip(CircleShape)
        .clickable(role = Role.Button, onClick = onClick)
        .semantics { contentDescription = "Shoot" }
        .border(4.dp, Color.White, CircleShape)
        .padding(8.dp)
        .background(Color.White, CircleShape),
)

/** The photo at [newest] in the library at [root], small, its room kept while there is none. */
@Composable
private fun Newest(newest: String?, root: String, pictures: Pictures, onOpen: (String) -> Unit) = Box(Modifier.size(56.dp)) {
    val edge = with(LocalDensity.current) { 56.dp.roundToPx() }
    val shown by produceState<Pair<String, ImageBitmap>?>(null, newest) {
        // One moved to the trash since shows no more.
        value = newest?.let { rel -> pictures.tile("$rel newest", File(root, rel), edge)?.let { rel to it.asImageBitmap() } }
    }
    val (rel, picture) = shown ?: return@Box
    Image(
        picture,
        contentDescription = "Newest photo, ${rel.substringAfterLast('/')}",
        Modifier.fillMaxSize().clip(MaterialTheme.shapes.small).clickable(role = Role.Button) { onOpen(rel) },
        contentScale = ContentScale.Crop,
    )
}

/** The settings, each a button to the list of what it can be set to. */
@Composable
private fun Strip(state: RemoteState) {
    var open by remember { mutableStateOf<UShort?>(null) }
    Row(Modifier.fillMaxWidth().height(72.dp).horizontalScroll(rememberScrollState()), Arrangement.SpaceEvenly, Alignment.CenterVertically) {
        for (setting in state.settings) Dial(setting, state.picks[setting.code]) { open = setting.code }
    }
    state.settings.find { it.code == open }?.let { Choices(it, state.picks[it.code], onClose = { open = null }) }
}

/** The setting's name over its value, the one picked while the camera has not reported it. */
@Composable
private fun Dial(setting: Setting, pick: Pick?, onClick: () -> Unit) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Column(
        Modifier.clip(MaterialTheme.shapes.small)
            // One the camera alone may change is greyed out.
            .clickable(enabled = setting.choices.isNotEmpty(), role = Role.Button, onClick = onClick)
            .semantics { if (pick != null) stateDescription = "Waiting for the camera" }
            .heightIn(min = 48.dp).widthIn(min = 72.dp)
            .padding(horizontal = 4.dp, vertical = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Caption(setting.name, maxLines = 1)
        Text(
            (pick?.value ?: setting.current).label,
            color = if (pick != null || setting.choices.isEmpty()) muted else MaterialTheme.colorScheme.onSurface,
            style = MaterialTheme.typography.titleMedium,
            maxLines = 1,
        )
        Box(Modifier.width(48.dp).height(2.dp)) { if (pick != null) LinearProgressIndicator(Modifier.fillMaxSize()) }
    }
}

/** What [setting] can be set to, from the foot of the screen, starting where it stands. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Choices(setting: Setting, pick: Pick?, onClose: () -> Unit) {
    val now = pick?.value ?: setting.current
    val at = remember { setting.choices.indexOf(now) }
    ModalBottomSheet(onDismissRequest = onClose, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Caption(setting.name, Modifier.padding(horizontal = Gutter))
        // Low enough to leave the live view in sight.
        LazyColumn(Modifier.heightIn(max = 320.dp), rememberLazyListState((at - 2).coerceAtLeast(0))) {
            items(setting.choices) { choice ->
                ListItem(
                    headlineContent = { Text(choice.label) },
                    trailingContent = if (choice != now) null else {
                        { Icon(painterResource(R.drawable.ic_check), contentDescription = null, tint = MaterialTheme.colorScheme.primary) }
                    },
                    colors = flatRow(),
                    modifier = Modifier.selectable(choice == now, role = Role.RadioButton) {
                        Remote.pick(setting, choice)
                        onClose()
                    },
                )
            }
        }
    }
}
