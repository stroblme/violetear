package io.github.stroblme.violetear.ui

import android.graphics.Bitmap
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.AnimationState
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.animateDecay
import androidx.compose.animation.splineBasedDecay
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsIgnoringVisibility
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsIgnoringVisibility
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.center
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toSize
import io.github.stroblme.violetear.LibraryState
import io.github.stroblme.violetear.Pictures
import io.github.stroblme.violetear.R
import io.github.stroblme.violetear.ffi.MapView
import io.github.stroblme.violetear.ffi.PhotoRow
import io.github.stroblme.violetear.ffi.Place
import io.github.stroblme.violetear.ffi.gathered
import io.github.stroblme.violetear.ffi.worldFit
import io.github.stroblme.violetear.ffi.worldFloor
import io.github.stroblme.violetear.photos
import java.io.File
import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.log2
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** A marker's picture and the frame around it, as the desktop's, a finger's 48 dp and more. */
private val PIN = 48.dp
private val FRAME = 2.dp

/** How far beyond the screen the world is painted ahead, as a part of a tile. */
private const val BEYOND = 0.25f

/** The photos close together at a whole zoom level, known by their [key], with their middle on the world point ([x], [y]). */
internal class Marker(val key: String, val x: Double, val y: Double, val photos: List<PhotoRow>) {
    /** The one that stands for them. */
    val best = photos.maxBy { it.stars }
}

/** Those of the grid's photos that have a place, gathered into markers once for each whole zoom level. */
internal class Places(photos: List<PhotoRow>) {
    private val located = photos.filter { it.place != null }
    private val spots = located.map { it.place!! }
    private val levels = HashMap<Int, List<Marker>>()
    private val working = Mutex()

    /** Whether there is a place for a map to show. */
    val any = spots.isNotEmpty()

    suspend fun at(level: Int): List<Marker> = working.withLock {
        withContext(Dispatchers.Default) {
            levels.getOrPut(level) { gathered(spots, level.toUInt()).map { Marker(it.key, it.x, it.y, it.members.map { at -> located[at.toInt()] }) } }
        }
    }

    /** The photos of the marker known by [key], `null` where none is left. */
    suspend fun of(key: String): List<PhotoRow>? = at(key.substringBefore('/').toInt()).find { it.key == key }?.photos

    /**
     * The view that has [place] close or shows every photo in [width] × [height] dp, with most of them
     * in its middle where that takes a zoom out past [least].
     */
    suspend fun fit(place: Place?, width: Float, height: Float, least: Double): MapView? {
        val fit = withContext(Dispatchers.Default) { worldFit(place?.let(::listOf) ?: spots, width.toDouble(), height.toDouble()) }
        if (fit == null || fit.zoom >= least) return fit
        val most = at(floor(least).toInt()).maxBy { it.photos.size }
        return MapView(most.x, most.y, least)
    }
}

/** What the map shows, kept while a photo lies over it and after Android ended the app in the background. */
internal class MapState(view: MapView? = null, panel: String? = null) {
    /** `null` until it is fitted to the photos or to [place]. */
    var view by mutableStateOf(view)

    /** The place Details asked for. */
    var place: Place? = null
        private set

    /** The marker whose photos lie in a panel. */
    var panel by mutableStateOf(panel)

    /** The markers on the screen and about it. */
    var markers = emptyList<Marker>()

    /** Where the map lies, and how dense its screen is. */
    var area: LayoutCoordinates? = null
    var density = 1f

    /** Show [place] close, or all the photos. */
    fun show(place: Place? = null) {
        this.place = place
        view = null
        panel = null
    }

    /** Where on the screen the picture lies that stands for the photo at [rel], `null` for one out of sight. */
    fun rect(rel: String): Rect? {
        val (view, area) = (view ?: return null) to (area?.takeIf { it.isAttached } ?: return null)
        val marker = markers.find { marker -> marker.photos.any { it.rel == rel } } ?: return null
        val on = area.size.toSize()
        val at = view.lies(marker.x, marker.y, density) + on.center
        return if (Rect(Offset.Zero, on).contains(at)) Rect(at + area.positionInRoot(), PIN.value * density / 2) else null
    }

    companion object {
        val Saver = listSaver<MapState, Any?>(
            { listOf(it.view?.x, it.view?.y, it.view?.zoom, it.panel) },
            { (x, y, zoom, panel) -> MapState(zoom?.let { MapView(x as Double, y as Double, it as Double) }, panel as String?) },
        )
    }
}

/** The whole level whose markers and names a view shows, one a hair under a level counting as it. */
private fun MapView.level() = floor(zoom + 1e-6).toInt()

/**
 * The [places] of the photos the grid shows on the bundled world, as [state] has it, under what
 * the grid of the [library] is called. A tap on a photo's marker opens it and one on a marker of several their panel.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun MapScreen(
    library: LibraryState,
    places: Places,
    state: MapState,
    pictures: Pictures,
    onClose: () -> Unit,
    onOpen: (PhotoRow, Marker) -> Unit,
) {
    BackHandler(onBack = onClose)
    Column(Modifier.fillMaxSize().semantics { paneTitle = "Map" }.windowInsetsPadding(WindowInsets.statusBarsIgnoringVisibility)) {
        ScreenBar(library.narrowed?.title ?: File(library.root.orEmpty()).name) { Action(R.drawable.ic_close, "Close", onClick = onClose) }
        TheMap(library.root.orEmpty(), places, state, pictures, onOpen)
    }
}

@Composable
private fun TheMap(root: String, places: Places, state: MapState, pictures: Pictures, onOpen: (PhotoRow, Marker) -> Unit) = BoxWithConstraints(Modifier.fillMaxSize().clipToBounds().onPlaced { state.area = it }) {
    val screen = Size(constraints.maxWidth.toFloat(), constraints.maxHeight.toFloat())
    val local = LocalDensity.current
    val density = local.density.also { state.density = it }
    val (page, ink) = MaterialTheme.colorScheme.run { surface to onSurface }
    val world = remember(page, ink, density) { World(page, ink, density, dark = page.luminance() < 0.5f) }
    DisposableEffect(world) { onDispose(world::clear) }
    val names = remember(page, ink, local) { Names(page, ink, local) }
    val least = remember(screen.height, density) { worldFloor((screen.height / density).toDouble()) }
    fun move(by: Double, at: Offset, pan: Offset) {
        state.view = state.view?.by(by, at, pan, screen, density, least)
    }

    val fitted by remember { derivedStateOf { state.view != null } }
    LaunchedEffect(screen, places, fitted) {
        // Less a marker each side, so the outermost show whole.
        fun inner(size: Float) = maxOf(size / density - 2 * PIN.value, PIN.value)
        if (!fitted) state.view = places.fit(state.place, inner(screen.width), inner(screen.height), least)
        // A turn of the phone may have the world fill the screen no longer.
        move(0.0, Offset.Zero, Offset.Zero)
    }
    LaunchedEffect(world, screen) {
        snapshotFlow { state.view?.let { world.tiles(it, screen, BEYOND) }.orEmpty() }.collectLatest(world::paint)
    }

    val level by remember { derivedStateOf { state.view?.level() } }
    // Those of the level before stay until the new ones are worked out.
    val labels by produceState(0 to emptyList<Label>(), names, level) { level?.let { value = it to names.at(it) } }
    val markers by produceState(emptyList<Marker>(), places, level) { level?.let { value = places.at(it) } }
    state.markers = markers
    val near by remember(screen, density) {
        derivedStateOf {
            val view = state.view ?: return@derivedStateOf emptyList()
            markers.filter { marker -> view.lies(marker.x, marker.y, density).let { abs(it.x) <= screen.width && abs(it.y) <= screen.height } }
        }
    }

    val columns = rememberGridColumns().count
    val window = LocalWindowInfo.current.containerSize
    Box(Modifier.fillMaxSize().travels(screen to density, ::move), Alignment.Center) {
        Canvas(Modifier.fillMaxSize()) {
            val view = state.view ?: return@Canvas
            drawIntoCanvas {
                world.draw(it.nativeCanvas, view, size)
                names.draw(it.nativeCanvas, labels.second, labels.first, view, size)
            }
        }
        for (marker in near) key(marker.key) {
            // As large as the grid's tile, so either finds what the other made.
            val picture = rememberPicture(marker.best, root, minOf(window.width, window.height) / columns, pictures)
            Pin(marker, picture, { state.view?.lies(marker.x, marker.y, density) ?: Offset.Zero }) {
                if (marker.photos.size > 1) state.panel = marker.key else onOpen(marker.best, marker)
            }
        }
    }
}

/** A marker, its middle [at] so far from the map's, with how many photos it holds. */
@Composable
private fun Pin(marker: Marker, picture: State<Bitmap?>, at: () -> Offset, onTap: () -> Unit) {
    val round = MaterialTheme.shapes.extraSmall
    Box(
        Modifier
            .graphicsLayer {
                at().let { (x, y) -> translationX = x; translationY = y }
                shadowElevation = 2.dp.toPx()
                shape = round
                clip = true
            }
            .size(PIN + FRAME * 2)
            .background(Color.White)
            .clickable(role = Role.Button, onClick = onTap)
            .semantics { contentDescription = photos(marker.photos.size) }
            .padding(FRAME)
            .clip(round)
            .picture(selected = false, shows(marker.best)) { picture.value },
    ) {
        // Five digits take the whole width.
        if (marker.photos.size > 1) Badge("${marker.photos.size}", Modifier.align(Alignment.BottomEnd).wrapContentWidth(Alignment.End, unbounded = true))
    }
}

/** The photos of the marker known by [key], `null` until they are found and where none is left. */
@Composable
internal fun Places.among(key: String?): List<PhotoRow>? {
    val found by produceState<Pair<String, List<PhotoRow>>?>(null, this, key) { value = key?.let { of(it) }?.let { key to it } }
    return found?.takeIf { it.first == key }?.second
}

/** The tiles of a marker's [listed] photos, one of which a tap opens as the panel slides off it. */
@Composable
internal fun MarkerPanel(listed: List<PhotoRow>, root: String, grow: Grow, pictures: Pictures, onClose: () -> Unit, onOpen: (PhotoRow) -> Unit) = Panel(onClose) { leave ->
    val columns = rememberGridColumns().count
    BoxWithConstraints(Modifier.weight(1f, fill = false)) {
        val edge = constraints.maxWidth / columns
        LazyVerticalGrid(
            GridCells.Fixed(columns),
            horizontalArrangement = Arrangement.spacedBy(Gap),
            verticalArrangement = Arrangement.spacedBy(Gap),
            contentPadding = WindowInsets.navigationBarsIgnoringVisibility.asPaddingValues(),
        ) {
            items(listed, key = { it.rel }) { photo -> Tile(photo, root, edge, grow, pictures, selected = false, onTap = { leave { onOpen(photo) } }) }
        }
    }
}

/** A fling goes on where Android is to animate nothing, as a list's does. */
private object Flings : MotionDurationScale {
    override val scaleFactor = 1f
}

/**
 * [move] a map by the fingers, one that drags or flings it, two that zoom about the point between
 * them, a double tap a level in, and a second tap that stays down and moves as in a photo. A finger
 * that lands stops what still moves and is no tap then.
 */
@Composable
private fun Modifier.travels(key: Any, move: (by: Double, at: Offset, pan: Offset) -> Unit): Modifier {
    val scope = rememberCoroutineScope()
    val going = remember { arrayOf<Job?>(null) }
    // Offsets are told from the map's middle.
    fun PointerInputScope.from(at: Offset) = at - size.toSize().center
    return pointerInput(key) {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false, PointerEventPass.Initial)
            if (going[0]?.isActive == true) down.consume()
            going[0]?.cancel()
        }
    }.pointerInput(key) {
        zoomed({ true }, onEnd = { speed ->
            going[0] = scope.launch(Flings) {
                var last = Offset.Zero
                AnimationState(Offset.VectorConverter, Offset.Zero, Offset(speed.x, speed.y)).animateDecay(splineBasedDecay(this@pointerInput)) {
                    move(0.0, Offset.Zero, value - last)
                    last = value
                }
            }
        }) { by, at, pan -> move(log2(by.toDouble()), from(at), pan) }
    }.pointerInput(key) {
        tapped(
            free = { true },
            onTap = {},
            onTwice = { at ->
                going[0] = scope.launch {
                    var done = 0f
                    animate(0f, 1f, animationSpec = moves()) { part, _ ->
                        move((part - done).toDouble(), from(at), Offset.Zero)
                        done = part
                    }
                }
            },
            onSlide = { at, by -> move(by / Doubling.toPx().toDouble(), from(at), Offset.Zero) },
        )
    }
}
