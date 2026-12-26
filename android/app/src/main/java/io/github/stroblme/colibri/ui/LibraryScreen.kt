package io.github.stroblme.colibri.ui

import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsIgnoringVisibility
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsIgnoringVisibility
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.LibraryModel
import io.github.stroblme.colibri.LibraryState
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.content.Content
import io.github.stroblme.colibri.content.Standing
import io.github.stroblme.colibri.ffi.Flag
import io.github.stroblme.colibri.ffi.PhotoRow
import io.github.stroblme.colibri.photos
import io.github.stroblme.colibri.remote.Link
import io.github.stroblme.colibri.remote.Remote
import io.github.stroblme.colibri.share
import java.io.File
import kotlinx.coroutines.launch

/**
 * The library's photos as a grid under their capture days, one of them full screen, or a selection of
 * them, or the [settings] or the [camera], which leave the grid where it is.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun LibraryScreen(model: LibraryModel, settings: Boolean, onSettings: (Boolean) -> Unit, camera: Boolean, onCamera: (Boolean) -> Unit) {
    val latest by model.state.collectAsState()
    // As it was last while the screen goes, since the model lets go of a library at once.
    val last = remember { arrayOf(latest) }
    if (latest.root != null) last[0] = latest
    val state = last[0]
    val snackbar = remember { SnackbarHostState() }
    // The whole library keeps its place while a folder, a tag or a search is shown from its top.
    val whole = rememberSaveable(state.root, saver = LazyGridState.Saver) { LazyGridState() }
    val part = remember(state.root, state.narrowed) { LazyGridState() }
    val grid = if (state.narrowed == null) whole else part
    val way = remember(grid) { Way() }
    // What is open is so again after Android ended the app in the background.
    var open by rememberSaveable(state.root) { mutableStateOf<String?>(null) }
    val grow = remember(state.root) { Grow(open != null) }
    var browsing by rememberSaveable { mutableStateOf(false) }
    var switching by rememberSaveable { mutableStateOf(false) }
    var selected by remember(state.root) { mutableStateOf(emptySet<String>()) }
    // The camera's newest photo, asked for before the library listed it.
    var awaited by remember(state.root) { mutableStateOf<String?>(null) }
    val remote by Remote.state.collectAsState()
    // What lets go of the camera, of the photos that wait and of a fetch, once it was asked for.
    var leaving by remember { mutableStateOf<(() -> Unit)?>(null) }
    fun leave(then: () -> Unit) {
        if (remote.waiting != null || remote.fetch != null) {
            leaving = then
        } else {
            Remote.leave()
            then()
        }
    }

    // What is undone first is what was done last, and with nothing left Back closes the library for
    // the Libraries screen, where Back leaves the app.
    BackHandler {
        when {
            selected.isNotEmpty() -> selected = emptySet()
            state.narrowed != null -> model.narrow(null)
            else -> leave { model.close() }
        }
    }

    state.message?.let { message ->
        LaunchedEffect(message) {
            snackbar.showSnackbar(message)
            model.said(null)
        }
    }
    remote.message?.let { message ->
        LaunchedEffect(message) {
            snackbar.showSnackbar(message)
            Remote.said(null)
        }
    }
    // A fetch lands one photo after another, so it is over before the library is walked for them,
    // unless the library is what shows or the camera went away.
    val landed = remote.newest.takeIf { remote.fetch == null || remote.link != Link.Up || !camera }
    LaunchedEffect(landed) { if (landed != null) model.rescan() }
    LaunchedEffect(awaited, state.photos) {
        if (state.photos.any { it.rel == awaited }) {
            grow.begin()
            open = awaited
            awaited = null
        }
    }

    leaving?.let { then ->
        // As it was when it was asked, whatever lands meanwhile.
        val (title, text, yes) = remember(then) { remote.lost() }
        Question(title, text, yes, { leaving = null }) {
            Remote.leave()
            then()
        }
    }

    val shown = open?.takeIf { state.photos.isNotEmpty() }
    val remoteShown = camera && shown == null
    Scaffold(
        snackbarHost = { if (!remoteShown) SnackbarHost(snackbar, Modifier.navigationBarsPadding().padding(bottom = BarRoom)) },
        contentWindowInsets = WindowInsets(0),
    ) { padding ->
        Box(Modifier.fillMaxSize().padding(padding)) {
            Pages(if (settings) null else camera, under = switching) { on ->
                when (on) {
                    null -> SettingsScreen(model, onClose = { onSettings(false) })
                    false -> Box(Modifier.fillMaxSize().below(grow, shown != null)) {
                        // The room of a system's bar a photo hides stays, so the grid does not move as it comes back.
                        Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.statusBarsIgnoringVisibility)) {
                            state.narrowed?.let { narrowed ->
                                ScreenBar(narrowed.title) { Action(R.drawable.ic_close, "Show the whole library") { model.narrow(null) } }
                            } ?: ScreenBar(File(state.root.orEmpty()).name, "Libraries and settings", onOpen = { switching = true })
                            // The room is kept when the bar goes, so the grid does not move as a walk ends.
                            Box(Modifier.fillMaxWidth().height(4.dp)) {
                                if (state.opening || state.walking || state.searching) LinearProgressIndicator(Modifier.fillMaxWidth())
                            }
                            if (state.photos.isEmpty()) {
                                Nothing(state, onSettings = { onSettings(true) })
                            } else {
                                Grid(
                                    state = state,
                                    grid = grid,
                                    way = way,
                                    grow = grow,
                                    pictures = model.pictures,
                                    selected = selected,
                                    onOpen = { open = it },
                                    onSelect = { selected = it },
                                )
                            }
                        }
                        val chosen = remember(state.photos, selected) { state.photos.filter { it.rel in selected } }
                        Box(Modifier.align(Alignment.BottomCenter)) {
                            Bars(chosen, { it.isEmpty() }) { chosen ->
                                when {
                                    chosen.isNotEmpty() -> SelectionBar(model, chosen, onDone = { selected = emptySet() })
                                    !state.opening -> BrowsePill(way, state.photos.isEmpty()) { browsing = true }
                                }
                            }
                        }
                    }
                    // The live view is not fetched under a photo.
                    true -> if (shown == null || grow.closing) RemoteScreen(
                        state.root.orEmpty(),
                        model,
                        snackbar,
                        onOpen = {
                            // What Browse narrowed the grid to may leave it out, and so may a library not walked yet.
                            if (state.narrowed != null) model.narrow(null)
                            if (remote.fetch != null) model.rescan()
                            awaited = it
                        },
                        onEnd = { leave {} },
                        onClose = { onCamera(false) },
                    )
                }
            }
            if (shown != null && !settings) {
                PhotoScreen(model, state, shown, grow, onShow = { open = it }, onClose = { open = null }) { photo ->
                    if (!camera) grid.show(state.cells, state.photos.indexOf(photo))
                    grow.aim(grid.takeIf { !camera }, photo.rel, shows(photo))
                }
            }
        }
    }

    if (switching) {
        LibraryPanel(
            model,
            state.root,
            remote.stands,
            onClose = { switching = false },
            onOpen = { leave { model.open(it) } },
            onCamera = { onCamera(true) },
            onSettings = { onSettings(true) },
        )
    }
    if (browsing) {
        BrowsePanel(model, state.narrowed, onClose = { browsing = false }) {
            selected = emptySet()
            model.narrow(it)
        }
    }
}

/** The way to Browse, which leaves the photos the whole screen as the grid goes down (user request 2026-12-24), unless it is [empty]. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun BrowsePill(way: Way, empty: Boolean, onBrowse: () -> Unit) =
    AnimatedVisibility(!way.down || empty, enter = slideInVertically { it }, exit = slideOutVertically { it }) {
        Pill("Browse", Modifier.windowInsetsPadding(WindowInsets.navigationBarsIgnoringVisibility).padding(bottom = 24.dp), onBrowse)
    }

/** The other libraries and the ways to the camera, which [stands] as it says, and to the settings, behind the open library's name, [root]. */
@Composable
private fun LibraryPanel(
    model: LibraryModel,
    root: String?,
    stands: String?,
    onClose: () -> Unit,
    onOpen: (String) -> Unit,
    onCamera: () -> Unit,
    onSettings: () -> Unit,
) {
    val pick = folderPicker(model, onPicked = onClose, onOpen)
    Panel(onClose) { leave ->
        Column(Modifier.padding(bottom = 8.dp)) {
            Libraries(model, Modifier.weight(1f, fill = false), now = root) { leave { if (it != root) onOpen(it) } }
            Command(R.drawable.ic_folder, "Choose folder", onClick = pick)
            Command(R.drawable.ic_camera, "Camera", stands) { leave(onCamera) }
            Command(R.drawable.ic_settings, "Settings") { leave(onSettings) }
        }
    }
}

@Composable
private fun Command(icon: Int, name: String, stands: String? = null, onClick: () -> Unit) = ListItem(
    headlineContent = { Text(name) },
    supportingContent = stands?.let { { Text(it) } },
    leadingContent = { Icon(painterResource(icon), contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant) },
    colors = flatRow(),
    modifier = Modifier.clickable(onClick = onClick),
)

/** The room the bars and the pill take at most at the foot of the screen, over the system's own. */
val BarRoom = 112.dp

/** What stands where no photo is, a failure's reason and never that there are none, or the way to the switch a search needs. */
@Composable
private fun Nothing(state: LibraryState, onSettings: () -> Unit) = Column(Modifier.fillMaxSize().padding(Gutter), Arrangement.Center, Alignment.CenterHorizontally) {
    val standing by Content.standing.collectAsState()
    Text(
        state.problem ?: when {
            state.searching -> "Searching…"
            state.off -> if (standing is Standing.Coming) "The search model is still downloading" else "Search by Content is off"
            state.narrowed != null -> "No results"
            state.opening || state.walking -> "Looking for photos…"
            else -> "No photos"
        },
        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        textAlign = TextAlign.Center,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    if (state.off) TextButton(onSettings) { Text("Settings") }
}

/** What a selection offers, at the foot of the screen in place of the pill. */
@Composable
private fun SelectionBar(model: LibraryModel, chosen: List<PhotoRow>, onDone: () -> Unit) {
    var rating by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf(false) }
    ActionBar(
        model,
        chosen,
        rating,
        onRate = { rating = !rating },
        onDelete = { deleting = true },
        lead = {
            Text(
                "${chosen.size} selected",
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.weight(1f).padding(start = 12.dp),
            )
        },
    )
    if (deleting) {
        TrashQuestion(chosen, onCancel = { deleting = false }) {
            deleting = false
            model.trash(chosen)
            onDone()
        }
    }
}

/** Ask whether [chosen] go to the trash, the one question there is, since the app trashes files itself and Android asks nothing. */
@Composable
fun TrashQuestion(chosen: List<PhotoRow>, onCancel: () -> Unit, onTrash: () -> Unit) = AlertDialog(
    onDismissRequest = onCancel,
    title = { Text("Move ${photos(chosen.size)} to the trash?") },
    text = {
        Text(
            when {
                chosen.any { it.partners.isNotEmpty() } -> "A RAW goes with its JPEG, and the Files or the Photos app can restore photos for 30 days."
                chosen.size == 1 -> "The Files or the Photos app can restore it for 30 days."
                else -> "The Files or the Photos app can restore them for 30 days."
            },
        )
    },
    confirmButton = { TextButton(onTrash) { Text("Move to Trash") } },
    dismissButton = { TextButton(onCancel) { Text("Cancel") } },
)

/**
 * What can be done with [chosen], a selection or the photo full screen, in one row between [lead]
 * and [end] on [color]. The star is lit where each of them has a rating or a flag, and a tap on it
 * opens the stars and the flags over the row, [rating], or closes them.
 */
@Composable
fun ActionBar(
    model: LibraryModel,
    chosen: List<PhotoRow>,
    rating: Boolean,
    onRate: () -> Unit,
    onDelete: () -> Unit,
    color: Color = MaterialTheme.colorScheme.surface,
    lead: @Composable RowScope.() -> Unit = {},
    end: @Composable () -> Unit = {},
) = Surface(color = color, contentColor = MaterialTheme.colorScheme.onSurface, modifier = Modifier.fillMaxWidth()) {
    Column(Modifier.navigationBarsPadding().padding(horizontal = 4.dp, vertical = 8.dp)) {
        Unfolds(rating, Modifier.align(Alignment.CenterHorizontally)) {
            // Lit where every photo has it.
            val stars = chosen.map { it.stars.toInt() }.distinct().singleOrNull() ?: 0
            val flag = chosen.map { it.flag }.distinct().singleOrNull() ?: Flag.NONE
            Rating(
                stars,
                flag,
                onStars = { model.rate(chosen, it) },
                onFlag = { model.flag(chosen, it) },
            )
        }
        Row(Modifier.fillMaxWidth(), Arrangement.SpaceEvenly, Alignment.CenterVertically) {
            lead()
            ShareButton(model, chosen)
            val rated = chosen.all { badge(it).isNotEmpty() }
            Action(if (rated) R.drawable.ic_star else R.drawable.ic_star_outline, "Rate", on = rated, onClick = onRate)
            Action(R.drawable.ic_delete, "Delete", onClick = onDelete)
            end()
        }
    }
}

/** Share [photos], as they are or without their place, through Android's share sheet. */
@Composable
private fun ShareButton(model: LibraryModel, photos: List<PhotoRow>) {
    var asking by remember { mutableStateOf(false) }
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    fun go(placeless: Boolean) {
        asking = false
        scope.launch { model.shared(photos, placeless)?.let { sent(context, it, model) } }
    }
    Box {
        Action(R.drawable.ic_share, "Share") { asking = true }
        DropdownMenu(asking, onDismissRequest = { asking = false }) {
            DropdownMenuItem(text = { Text("As it is") }, onClick = { go(false) })
            DropdownMenuItem(text = { Text("Without the place") }, onClick = { go(true) })
        }
    }
}

private fun sent(context: Context, files: List<File>, model: LibraryModel) {
    runCatching { share(context, files) }.onFailure { model.fail("Cannot share", it) }
}
