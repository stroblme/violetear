package io.github.stroblme.violetear.ui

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
import io.github.stroblme.violetear.LibraryModel
import io.github.stroblme.violetear.LibraryState
import io.github.stroblme.violetear.R
import io.github.stroblme.violetear.content.Content
import io.github.stroblme.violetear.content.Standing
import io.github.stroblme.violetear.ffi.Flag
import io.github.stroblme.violetear.ffi.PhotoRow
import io.github.stroblme.violetear.photos
import io.github.stroblme.violetear.remote.Link
import io.github.stroblme.violetear.remote.Remote
import io.github.stroblme.violetear.share
import java.io.File
import java.io.Serializable
import kotlinx.coroutines.launch

/** What fills the screen below a photo. */
private enum class Ground { Grid, Map, Camera, Settings }

/**
 * What lies over the grid, a [photo], of the marker known by [from] or of the grid, or the [map], or
 * both of them, the map [over] the photo or below it. Each is there once at most, so Back never nests.
 */
internal data class Over(val photo: String? = null, val from: String? = null, val map: Boolean = false, private val over: Boolean = false) : Serializable {
    /** Nothing lies over the map. */
    val mapInFront get() = map && (over || photo == null)

    fun opened(photo: String, from: String? = null) = copy(photo = photo, from = from, over = false)

    fun mapped() = copy(map = true, over = true)

    fun back() = if (mapInFront) copy(map = false, over = false) else copy(photo = null, from = null)
}

/**
 * The library's photos as a grid under their capture days, one of them full screen, or a selection of
 * them, or the map, the [settings] or the [camera], which leave the grid where it is.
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
    var over by rememberSaveable(state.root) { mutableStateOf(Over()) }
    val grow = remember(state.root) { Grow(over.photo != null) }
    val map = rememberSaveable(state.root, saver = MapState.Saver) { MapState() }
    val places = remember(state.photos) { Places(state.photos) }
    var browsing by rememberSaveable { mutableStateOf(false) }
    var switching by rememberSaveable { mutableStateOf(false) }
    var details by remember(state.root) { mutableStateOf<PhotoRow?>(null) }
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
            over = over.opened(awaited!!)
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

    // A photo opened from a marker is swiped through that marker's.
    val listed = if (over.from == null) state.photos else places.among(over.from).orEmpty()
    val shown = over.photo?.takeIf { listed.isNotEmpty() && !over.mapInFront }
    val ground = if (settings) Ground.Settings else if (over.map) Ground.Map else if (camera) Ground.Camera else Ground.Grid
    val remoteShown = ground == Ground.Camera && shown == null
    Scaffold(
        snackbarHost = { if (!remoteShown) SnackbarHost(snackbar, Modifier.navigationBarsPadding().padding(bottom = BarRoom)) },
        contentWindowInsets = WindowInsets(0),
    ) { padding ->
        Box(Modifier.fillMaxSize().padding(padding)) {
            Pages(ground, under = switching || details != null || over.photo != null) { on ->
                when (on) {
                    Ground.Settings -> SettingsScreen(model, onClose = { onSettings(false) })
                    Ground.Map -> Box(Modifier.fillMaxSize().below(grow, shown != null)) {
                        // A photo that was the last of its marker as it went to the trash is not there to go back to.
                        MapScreen(state, places, map, model.pictures, onClose = { over = if (over.mapInFront) over.back() else Over() }) { photo, from ->
                            grow.begin(map.rect(photo.rel), shows(photo))
                            over = over.opened(photo.rel, from.key)
                        }
                    }
                    Ground.Grid -> Box(Modifier.fillMaxSize().below(grow, shown != null)) {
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
                                    onOpen = { over = over.opened(it) },
                                    onSelect = { selected = it },
                                )
                            }
                        }
                        val chosen = remember(state.photos, selected) { state.photos.filter { it.rel in selected } }
                        Box(Modifier.align(Alignment.BottomCenter)) {
                            Bars(chosen, { it.isEmpty() }) { chosen ->
                                when {
                                    chosen.isNotEmpty() -> SelectionBar(model, chosen, onDone = { selected = emptySet() })
                                    !state.opening -> BrowsePill(way, state.photos.isEmpty(), places.any, onBrowse = { browsing = true }) {
                                        map.show()
                                        over = over.mapped()
                                    }
                                }
                            }
                        }
                    }
                    // The live view is not fetched under a photo.
                    Ground.Camera -> if (shown == null || grow.closing) RemoteScreen(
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
                PhotoScreen(model, remember(state, listed) { state.copy(photos = listed) }, shown, grow, onShow = { over = over.copy(photo = it) }, onDetails = { details = it }, onClose = { over = over.back() }) { photo ->
                    if (ground == Ground.Map) return@PhotoScreen grow.aim(map.rect(photo.rel), shows(photo))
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
    details?.let { photo ->
        DetailsPanel(model, photo, onClose = { details = null }) {
            map.show(it)
            over = over.mapped()
        }
    }
    places.among(map.panel)?.let { photos ->
        if (over.map) MarkerPanel(photos, state.root.orEmpty(), grow, model.pictures, onClose = { map.panel = null }) {
            // It stands there as the panel slides off it.
            grow.begin(null, 1f, at = 1f)
            over = over.opened(it.rel, map.panel)
        }
    }
    if (browsing) {
        BrowsePanel(model, state.narrowed, onClose = { browsing = false }) {
            selected = emptySet()
            model.narrow(it)
        }
    }
}

/**
 * The way to Browse, and to the map where photos are [placed], which leave the photos the whole screen
 * as the grid goes down (user request 2026-12-24), unless it is [empty].
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun BrowsePill(way: Way, empty: Boolean, placed: Boolean, onBrowse: () -> Unit, onMap: () -> Unit) =
    AnimatedVisibility(!way.down || empty, enter = slideInVertically { it }, exit = slideOutVertically { it }) {
        Row(Modifier.windowInsetsPadding(WindowInsets.navigationBarsIgnoringVisibility).padding(bottom = 24.dp), Arrangement.spacedBy(8.dp)) {
            Pill("Browse", onClick = onBrowse)
            if (placed) RoundPill(R.drawable.ic_map, "Map", onMap)
        }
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
