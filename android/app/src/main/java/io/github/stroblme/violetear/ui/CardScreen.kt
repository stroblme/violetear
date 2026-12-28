package io.github.stroblme.violetear.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsIgnoringVisibility
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.round
import androidx.compose.ui.unit.toIntSize
import androidx.lifecycle.compose.LifecycleStartEffect
import io.github.stroblme.violetear.Cell
import io.github.stroblme.violetear.LibraryModel
import io.github.stroblme.violetear.R
import io.github.stroblme.violetear.ffi.CardShot
import io.github.stroblme.violetear.remote.Card
import io.github.stroblme.violetear.remote.Fetch
import io.github.stroblme.violetear.remote.Remote
import io.github.stroblme.violetear.remote.RemoteState
import io.github.stroblme.violetear.remote.day
import io.github.stroblme.violetear.remote.lies
import io.github.stroblme.violetear.remote.shape
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Tiles in a row of an upright phone until a pinch changes them, many since a small preview has 160 pixels, and what they are kept under. */
private const val COLUMNS = 5
private const val KEY = "card columns"

/** The room under the grid for a selection's bar over a fetch's. */
private val FootRoom = 136.dp

/** How many photos ahead of what is in view the card is listed, two screens of them, since each page listed puts off the previews. */
private const val AHEAD = 100

/** How long a photo opened rests before its large preview is asked for, which holds up all else on the camera for up to 8 s. */
private const val RESTS = 300L

/**
 * The photos on the camera's card under their days, one of them full screen or a selection of them,
 * whose JPEGs are fetched into [model]'s library.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun CardScreen(state: RemoteState, model: LibraryModel, snackbar: SnackbarHostState, onClose: () -> Unit) {
    val card = state.card ?: Card()
    val library by model.state.collectAsState()
    val grid = rememberLazyGridState()
    val grow = remember { Grow() }
    // The numbers name other photos once the card is opened anew.
    var open by remember(card.opened) { mutableStateOf<UInt?>(null) }
    var selected by remember(card.opened) { mutableStateOf(emptySet<Int>()) }
    val chosen = remember(card.shots, selected) { card.shots.filter { it.id in selected } }
    val new = remember(card.shots) { card.shots.filter { it.jpeg != null && !it.held } }
    val opened = open?.let { number -> card.shots.indexOfFirst { it.number == number } }?.takeIf { it >= 0 }

    DisposableEffect(Unit) {
        Remote.openCard()
        onDispose { Remote.closeCard() }
    }
    LaunchedEffect(card.opened, card.news) { if (card.news > 0) Remote.list(again = false, model::shots) }
    LaunchedEffect(library.photos) { Remote.list(again = true, model::shots) }

    /** The photos in sight by their places, first the one opened and those beside it, whose tiles are there for it to go back to. */
    fun sight(): List<Int> {
        val beside = if (opened == null) emptyList() else listOf(opened, opened + 1, opened - 1).filter { it in card.shots.indices }
        return beside + (grid.layoutInfo.visibleItemsInfo.mapNotNull { (card.cells.getOrNull(it.index) as? Cell.Photo)?.at } - beside.toSet())
    }
    val scope = rememberCoroutineScope()
    LifecycleStartEffect(card.shots, opened) {
        val asks = scope.launch {
            snapshotFlow(::sight).collect { sight ->
                Remote.previews(sight.map(card.shots::get))
                // What a fling passes by meanwhile is never asked for.
                delay(100)
            }
        }
        onStopOrDispose {
            asks.cancel()
            Remote.previews(emptyList())
        }
    }
    LaunchedEffect(card, opened) {
        snapshotFlow { (sight().maxOrNull() ?: 0) + AHEAD >= card.shots.size }.collect { near ->
            if (near && card.problem == null) Remote.moreShots()
        }
    }

    BackHandler { if (selected.isNotEmpty()) selected = emptySet() else onClose() }
    Surface(Modifier.below(grow, opened != null)) {
        Box(Modifier.fillMaxSize()) {
            // As in the library, so the grid does not move under a photo.
            Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.statusBarsIgnoringVisibility)) {
                ScreenBar("Photos on the card") {
                    if (new.isNotEmpty()) TextButton({ selected += new.map { it.id } }, Modifier.heightIn(min = 48.dp)) { Text("Select new") }
                    Action(R.drawable.ic_close, "Close", onClick = onClose)
                }
                // Only where whoever looks waits for it, and its room stays.
                Box(Modifier.fillMaxWidth().height(4.dp)) {
                    if (card.listing && (card.cells.isEmpty() || !grid.canScrollForward)) LinearProgressIndicator(Modifier.fillMaxWidth())
                }
                Box(Modifier.weight(1f)) {
                    if (card.cells.isEmpty()) {
                        Box(Modifier.fillMaxSize(), Alignment.Center) {
                            if (card.problem != null) Problem(card.problem) else if (card.end && !card.listing) Caption("No photos")
                        }
                    } else {
                        CardGrid(card, grid, grow, selected, onOpen = { open = it }, onSelect = { selected = it })
                    }
                    Waiting(state)
                }
            }
            Column(Modifier.align(Alignment.BottomCenter)) {
                if (opened == null) SnackbarHost(snackbar)
                Foot(state.fetch, "${chosen.size} selected, ${megabytes(chosen)}".takeIf { chosen.isNotEmpty() }) {
                    Remote.fetch(chosen)
                    selected = emptySet()
                }
            }
        }
    }
    if (opened != null) {
        CardPhoto(state, card.shots, opened, grow, snackbar, onShow = { open = it }, onClose = { open = null }) { at ->
            grid.show(card.cells, at)
            card.shots[at].let { grow.aim(grid, it.id, shows(it)) }
        }
    }
}

/**
 * [card]'s photos as the library's grid shows its own. A tap opens one, which [grow] takes out of its
 * tile, or picks it while any is [selected], which a long press starts, and a finger that goes on from there picks the JPEGs it passes.
 */
@Composable
private fun CardGrid(card: Card, grid: LazyGridState, grow: Grow, selected: Set<Int>, onOpen: (UInt) -> Unit, onSelect: (Set<Int>) -> Unit) {
    val window = LocalWindowInfo.current.containerSize
    // As large held sideways as upright.
    val columns = rememberColumns(KEY, COLUMNS) { (it * window.width.toFloat() / minOf(window.width, window.height)).roundToInt() }
    Days(
        card.cells,
        card.shots,
        { it.id },
        grid,
        grow,
        columns,
        FootRoom,
        selected,
        onSelect,
        selects = { it.jpeg != null },
        tail = { card.problem?.let { item(span = { GridItemSpan(maxLineSpan) }) { Problem(it) } } },
    ) { shot, _, rest ->
        CardTile(
            shot,
            grow,
            shot.id in selected,
            onTap = {
                when {
                    selected.isEmpty() -> {
                        grow.begin(grid, shot.id, shows(shot))
                        onOpen(shot.number)
                    }
                    shot.jpeg == null -> Remote.said(ONLY_JPEG)
                    shot.id in selected -> onSelect(selected - shot.id)
                    else -> onSelect(selected + shot.id)
                }
            },
            onHold = { if (shot.jpeg == null) Remote.said(ONLY_JPEG) else rest() },
        )
    }
}

/** What a grid knows a photo by, its number as one Android can keep. */
private val CardShot.id get() = number.toInt()

/** One photo's tile, whose picture is drawn as it comes, with nothing laid out again. */
@Composable
private fun CardTile(shot: CardShot, grow: Grow, selected: Boolean, onTap: () -> Unit, onHold: () -> Unit) = Box(
    Modifier.aspectRatio(1f)
        .tile(grow, shot.id, MaterialTheme.shapes.extraSmall)
        .picture(selected, shows(shot)) { Remote.preview(shot) }
        .combinedClickable(onLongClick = onHold, onLongClickLabel = "Select", onClick = onTap)
        .semantics {
            contentDescription = shot.name
            this.selected = selected
            // It is read in place of whether the tile is selected.
            mark(shot)?.let { stateDescription = if (selected) "Selected, $it" else it }
        },
) {
    if (shot.jpeg == null) {
        Badge(kind(shot), Modifier.align(Alignment.TopEnd))
    } else if (shot.held) {
        Icon(
            painterResource(R.drawable.ic_check),
            contentDescription = null,
            tint = Color.White,
            modifier = Modifier.align(Alignment.TopEnd).padding(4.dp).background(Veil, MaterialTheme.shapes.extraSmall).size(20.dp),
        )
    }
}

/** How much of [shot] its tile shows. */
private fun shows(shot: CardShot) = if (shot.jpeg == null) DIM else 1f

/** What marks [shot] in words, `null` for one there is only to fetch. */
private fun mark(shot: CardShot): String? = if (shot.jpeg == null) "${kind(shot)} alone" else "In the library".takeIf { shot.held }

private const val ONLY_JPEG = "Only JPEG files are fetched"

/** The format of a photo without a JPEG. */
private fun kind(shot: CardShot) = if (shot.name.endsWith(".ARW", ignoreCase = true)) "RAW" else "HEIF"

/** How much there is to fetch of [shots]. */
private fun megabytes(shots: List<CardShot>) = "${(shots.sumOf { it.jpeg ?: 0u } + 999_999u) / 1_000_000u} MB"

/** Why the card is not listed, or not further, in the session's words. */
@Composable
private fun Problem(why: String) = Column(Modifier.fillMaxWidth().padding(Gutter), horizontalAlignment = Alignment.CenterHorizontally) {
    Text(why, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
    TextButton({ Remote.moreShots() }, Modifier.heightIn(min = 48.dp)) { Text("Try again") }
}

/** The foot of the screen, a [fetch] under way over what can be fetched as [chosen] says it, neither of which has to be there. */
@Composable
private fun Foot(fetch: Fetch?, chosen: String?, enabled: Boolean = true, color: Color = MaterialTheme.colorScheme.surface, onFetch: () -> Unit) =
    Bars(fetch to chosen, { it == null to null }) { (fetch, chosen) ->
        if (fetch == null && chosen == null) return@Bars
        Surface(color = color, contentColor = MaterialTheme.colorScheme.onSurface) {
            Column(Modifier.animateContentSize(moves()).navigationBarsPadding().padding(vertical = 8.dp)) {
                if (fetch != null) {
                    Row(Modifier.padding(start = Gutter, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f), Arrangement.spacedBy(8.dp)) {
                            Text("$fetch", style = MaterialTheme.typography.titleMedium)
                            LinearProgressIndicator({ fetch.part }, Modifier.fillMaxWidth())
                        }
                        TextButton({ Remote.stopFetch() }, Modifier.heightIn(min = 48.dp)) { Text("Stop") }
                    }
                }
                if (chosen != null) {
                    Row(Modifier.padding(horizontal = Gutter), verticalAlignment = Alignment.CenterVertically) {
                        Text(chosen, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
                        Button(onFetch, Modifier.heightIn(min = 48.dp), enabled) { Text("Fetch") }
                    }
                }
            }
        }
    }

/**
 * The photo [at] its place among [shots] full screen on black, as far as it [grow]s there, swiped
 * sideways, each reported to [onShow] by its number. Its small preview stands there until the large
 * one comes, and [aim] brings the tile of one into sight for it to go back to.
 */
@Composable
private fun CardPhoto(
    state: RemoteState,
    shots: List<CardShot>,
    at: Int,
    grow: Grow,
    snackbar: SnackbarHostState,
    onShow: (UInt) -> Unit,
    onClose: () -> Unit,
    aim: suspend (Int) -> Unit,
) {
    val pager = rememberPagerState(at) { shots.size }
    val shot = shots[pager.currentPage.coerceAtMost(shots.lastIndex)]
    var bars by remember { mutableStateOf(true) }
    var zoomed by remember { mutableStateOf(false) }
    LaunchedEffect(shot.number) {
        onShow(shot.number)
        Remote.largePreview(null)
        delay(RESTS)
        Remote.largePreview(shot)
    }
    DisposableEffect(Unit) { onDispose { Remote.largePreview(null) } }
    LaunchedEffect(pager.settledPage) { if (grow.part == 1f) aim(pager.settledPage) }
    GrowBack(grow, aim = {
        pager.rests()
        aim(pager.currentPage)
    }, onClose)
    BlackScreen(bars || grow.closing, grow)
    // The light theme's accent would hardly show on the black.
    VioletearTheme(dark = true) {
        Box(Modifier.fillMaxSize().blackens(grow)) {
            HorizontalPager(pager, key = { shots[it].number.toInt() }, beyondViewportPageCount = 1, pageSpacing = 16.dp, userScrollEnabled = !zoomed) { page ->
                Preview(shots[page], grow, page == pager.settledPage, { zoomed = it }) { bars = !bars }
            }
            AnimatedVisibility(bars, Modifier.comes(grow), enter = fadeIn(), exit = fadeOut()) {
                Column {
                    Column(Modifier.fillMaxWidth().background(Shade).statusBarsPadding().padding(horizontal = Gutter, vertical = 8.dp)) {
                        Text(shot.name, color = Color.White, style = MaterialTheme.typography.titleMedium, maxLines = 1)
                        Caption(listOfNotNull(title(shot.day.toString()), mark(shot)).joinToString("  "), maxLines = 1)
                    }
                    Waiting(state)
                }
            }
            Column(Modifier.align(Alignment.BottomCenter)) {
                SnackbarHost(snackbar)
                AnimatedVisibility(bars, Modifier.comes(grow), enter = fadeIn(), exit = fadeOut()) {
                    Column {
                        Box(Modifier.fillMaxWidth().height(4.dp)) { if (Remote.awaited != null) LinearProgressIndicator(Modifier.fillMaxWidth()) }
                        val said = if (shot.jpeg == null) ONLY_JPEG else megabytes(listOf(shot))
                        Foot(state.fetch, said, enabled = shot.jpeg != null, color = Shade) { Remote.fetch(listOf(shot)) }
                    }
                }
            }
        }
    }
}

/**
 * The preview of [shot] fitted to the screen in the shape of the photo, so the large one takes the
 * place of the small one to the pixel, zoomed or not.
 */
@Composable
private fun Preview(shot: CardShot, grow: Grow, current: Boolean, onZoomed: (Boolean) -> Unit, onTap: () -> Unit) {
    val zoom = rememberZoom(shot.number, current, onZoomed)
    fun shown(screen: Size): Size {
        val picture = Remote.preview(shot, larger = true) ?: return screen
        val own = picture.width.toFloat() / picture.height
        return Size(lies(own, shot.shape) ?: own, 1f).fitting(screen)
    }
    Canvas(Modifier.fillMaxSize().semantics { contentDescription = shot.name }.zooms(shot.number, zoom, ::shown, onTap).zoomed(zoom, grow, ::shown)) {
        val picture = Remote.preview(shot, larger = true) ?: return@Canvas
        val shown = shown(size)
        drawImage(picture.asImageBitmap(), dstOffset = corner(size, shown).round(), dstSize = shown.toIntSize())
    }
}
