package io.github.stroblme.violetear.ui

import android.app.Activity
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.animate
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitTouchSlopOrCancellation
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.drag
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.changedToDownIgnoreConsumed
import androidx.compose.ui.input.pointer.changedToUp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.input.pointer.util.addPointerInputChange
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.round
import androidx.compose.ui.unit.toSize
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import io.github.stroblme.violetear.LibraryModel
import io.github.stroblme.violetear.LibraryState
import io.github.stroblme.violetear.Part
import io.github.stroblme.violetear.Parts
import io.github.stroblme.violetear.Player
import io.github.stroblme.violetear.R
import io.github.stroblme.violetear.Video
import io.github.stroblme.violetear.ffi.Details
import io.github.stroblme.violetear.ffi.Mark
import io.github.stroblme.violetear.ffi.PhotoRow
import io.github.stroblme.violetear.ffi.Place
import io.github.stroblme.violetear.ffi.clip
import io.github.stroblme.violetear.play
import java.io.File
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale
import kotlin.math.abs
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * The photo at [open] full screen, as far as it [grow]s there, swiped sideways through [state]'s
 * photos, each reported to [onShow]. [aim] brings the tile of one into sight for it to go back
 * to. It lies on black in both themes, since a white page around a photo makes it look darker than
 * it is.
 */
@Composable
internal fun PhotoScreen(
    model: LibraryModel,
    state: LibraryState,
    open: String,
    grow: Grow,
    onShow: (String) -> Unit,
    onDetails: (PhotoRow) -> Unit,
    onClose: () -> Unit,
    aim: suspend (PhotoRow) -> Unit,
) {
    val photos = state.photos
    val pager = rememberPagerState(photos.indexOfFirst { it.rel == open }.coerceAtLeast(0)) { photos.size }
    // The list may change around the photo in view, which stays in view. The first list counts as a
    // change, since Android restores the pager by a page's number after it ended the app.
    val before = remember { arrayOf(emptyList<PhotoRow>()) }
    if (before[0] !== photos) {
        Snapshot.withoutReadObservation {
            val now = photos.indexOfFirst { it.rel == open }
            // A copy just saved may take the very place its original had.
            val shown = before[0].getOrNull(pager.currentPage)?.rel == open
            if (now >= 0 && !(shown && now == pager.currentPage)) pager.requestScrollToPage(now)
        }
        before[0] = photos
    }
    val photo = photos[pager.currentPage.coerceAtMost(photos.lastIndex)]
    LaunchedEffect(photo.rel) { onShow(photo.rel) }
    var bars by remember { mutableStateOf(true) }
    var zoomed by remember { mutableStateOf(false) }
    var rating by remember { mutableStateOf(false) }
    // The photo asked about, whatever a walk puts in its place meanwhile.
    var deleting by remember { mutableStateOf<PhotoRow?>(null) }
    // The photo is being decoded for the editor, which a swipe to another calls off.
    var opening by remember(photo.rel) { mutableStateOf(false) }
    val root = File(state.root.orEmpty())
    val clip by key(photo.rel, photo.stamp) {
        produceState<Video?>(null) { if (photo.mark != Mark.VIDEO) value = withContext(Dispatchers.IO) { clipOf(photo, root) } }
    }
    val editing by model.editing.collectAsState()
    val edited = editing?.takeIf { !it.left }
    if (opening) {
        // A 3:2 photo upright then fills the screen's width pixel for pixel, and every pixel more
        // makes each change slower to show.
        val edge = LocalWindowInfo.current.containerSize.run { minOf(width, height) * 3 / 2 }
        LaunchedEffect(photo.rel) {
            model.edit(photo, edge)
            opening = false
        }
    }
    // The grid goes along behind the photo, so the tile is there by the time Back is asked for.
    LaunchedEffect(pager.settledPage) { if (grow.part == 1f) aim(photo) }
    GrowBack(grow, aim = {
        pager.rests()
        aim(photos[pager.currentPage])
    }, onClose)
    BlackScreen(bars || grow.closing, grow)

    val context = LocalContext.current
    // One muted leaves the next one muted too, until Photo closes.
    val muted = remember { mutableStateOf(false) }
    val settled = photos.getOrNull(pager.settledPage)
    val player = settled?.takeIf { it.mark == Mark.VIDEO }?.let {
        val file = root.resolve(it.rel)
        remember(file, it.stamp) {
            Player(context, Video(file), muted) {
                runCatching { play(context, file) }.onFailure { e -> model.fail("Cannot play this video", e) }
            }
        }
    }
    // Swiped away it stops at once, and not only as the next one settles.
    LaunchedEffect(photo.rel) { if (photo.rel != settled?.rel) player?.pause() }
    // Whatever stops it brings the bars, its end and a call too, but not a swipe.
    var played by remember(player) { mutableStateOf(false) }
    LaunchedEffect(player, player?.playing) {
        if (player?.playing == true) played = true else if (played && photo.rel == settled?.rel) bars = true
    }
    // A video that began stops with the bars and goes on without them.
    fun tap() {
        when {
            player?.begun != true -> bars = !bars
            player.playing -> player.pause()
            else -> {
                bars = false
                player.play()
            }
        }
    }

    Box(Modifier.fillMaxSize().blackens(grow).then(if (edited == null) Modifier else Modifier.clearAndSetSemantics {})) {
        HorizontalPager(
            state = pager,
            key = { photos.getOrNull(it)?.rel ?: it },
            beyondViewportPageCount = 1,
            pageSpacing = 16.dp,
            userScrollEnabled = !zoomed,
        ) { page ->
            photos.getOrNull(page)?.let {
                val current = page == pager.settledPage
                Page(
                    model,
                    it,
                    root.resolve(it.rel),
                    grow,
                    current,
                    clip.takeIf { _ -> current && it.rel == photo.rel },
                    player.takeIf { current },
                    onZoomed = { zoomed = it },
                    onPlay = { if (player?.begun == true) tap() else player?.play() },
                    onTap = ::tap,
                )
            }
        }
        AnimatedVisibility(bars, Modifier.comes(grow), enter = fadeIn(), exit = fadeOut()) {
            Column(Modifier.fillMaxWidth().background(Shade).statusBarsPadding().padding(horizontal = Gutter, vertical = 8.dp)) {
                Text(photo.rel.substringAfterLast('/'), color = Color.White, style = MaterialTheme.typography.titleMedium, maxLines = 1)
                val motion = if (clip != null) "Motion" else ""
                Text(
                    listOf(title(photo.day), badge(photo), motion).filter { it.isNotEmpty() }.joinToString("  "),
                    color = Muted,
                    style = MaterialTheme.typography.labelMedium,
                    modifier = Modifier.semantics {
                        contentDescription = (listOf(title(photo.day)) + said(photo) + motion).filter { it.isNotEmpty() }.joinToString()
                    },
                )
            }
        }
        AnimatedVisibility(bars, Modifier.align(Alignment.BottomCenter).comes(grow), enter = fadeIn(), exit = fadeOut()) {
            // The light theme's accent would hardly show on the black.
            VioletearTheme(dark = true) {
                Column {
                    // Its room stays.
                    Box(Modifier.fillMaxWidth().height(4.dp)) { if (opening) LinearProgressIndicator(Modifier.fillMaxWidth()) }
                    val shown = player.takeIf { photo.rel == settled?.rel }
                    Unfolds(photo.mark == Mark.VIDEO && shown?.failed != true) { SeekBar(shown, muted.value) }
                    ActionBar(
                        model,
                        listOf(photo),
                        rating,
                        onRate = { rating = !rating },
                        onDelete = { deleting = photo },
                        color = Shade,
                        lead = {
                            AnimatedVisibility(photo.mark != Mark.VIDEO, enter = fadeIn(moves()) + expandHorizontally(moves()), exit = fadeOut(moves()) + shrinkHorizontally(moves())) {
                                Action(R.drawable.ic_edit, "Edit") { opening = true }
                            }
                        },
                        end = { Action(R.drawable.ic_info, "Details") { onDetails(photo) } },
                    )
                }
            }
        }
    }
    deleting?.let { asked ->
        TrashQuestion(listOf(asked), onCancel = { deleting = null }) {
            deleting = null
            model.trash(listOf(asked))
            // The pager shows the next one in its place, or the one before the last.
            if (photos.all { it.rel == asked.rel }) onClose()
        }
    }
    Crossfade(edited, if (edited == null) Modifier.pointerInput(Unit) { deaf() } else Modifier, moves()) { shown ->
        if (shown == null) return@Crossfade
        EditScreen(model, shown, moves = clip?.file == shown.file, onSaved = { rel ->
            onShow(rel)
            model.leave(shown)
        })
    }
}

/** Take every finger from an editor that goes, as the core let go of its photo. */
private suspend fun PointerInputScope.deaf() = awaitPointerEventScope {
    while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
}

/** What the bars over a photo are drawn on. */
val Shade = Color.Black.copy(alpha = 0.6f)
private val Muted = Color.White.copy(alpha = 0.7f)

/** How many screens on black there are, one of which may go as another comes. */
private var blacks = 0

/** The system's bars in white over the black, hidden with the photo's own, and as the theme has them once it closes or [grow] shows more of what lies below. */
@Composable
internal fun BlackScreen(bars: Boolean, grow: Grow? = null) {
    val view = LocalView.current
    val window = (view.context as Activity).window
    val insets = remember { WindowCompat.getInsetsController(window, view) }
    val dark = isSystemInDarkTheme()
    // Again with each change of the configuration, as `enableEdgeToEdge` then gives them the theme's.
    val black by remember(grow) { derivedStateOf { grow == null || grow.part > 0.5f } }
    DisposableEffect(LocalConfiguration.current, black) {
        if (!black) return@DisposableEffect onDispose {}
        blacks++
        insets.isAppearanceLightStatusBars = false
        insets.isAppearanceLightNavigationBars = false
        onDispose {
            if (--blacks > 0) return@onDispose
            insets.isAppearanceLightStatusBars = !dark
            insets.isAppearanceLightNavigationBars = !dark
        }
    }
    DisposableEffect(Unit) { onDispose { insets.show(WindowInsetsCompat.Type.systemBars()) } }
    LaunchedEffect(bars) {
        WindowInsetsCompat.Type.systemBars().let { if (bars) insets.show(it) else insets.hide(it) }
    }
}

/** The clip of the motion [photo] in the library at [root], behind the still in its own file or in the MOV an iPhone writes beside it. */
private fun clipOf(photo: PhotoRow, root: File): Video? {
    val file = root.resolve(photo.rel)
    return clip(file.path)?.let { Video(file, it.start.toLong(), it.length.toLong()) }
        ?: photo.partners.find { it.endsWith(".mov", ignoreCase = true) }?.let { Video(root.resolve(it)) }
}

/**
 * One photo of the pager, fitted to the screen until a pinch or a double tap zooms it, as far out
 * of its tile as [grow] says, with its
 * [clip] in its place while a finger rests on it. A video has its [player] while it is in front,
 * which [onPlay] starts, and is not zoomed.
 */
@Composable
private fun Page(
    model: LibraryModel,
    photo: PhotoRow,
    file: File,
    grow: Grow,
    current: Boolean,
    clip: Video?,
    player: Player?,
    onZoomed: (Boolean) -> Unit,
    onPlay: () -> Unit,
    onTap: () -> Unit,
) = BoxWithConstraints(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
    val context = LocalContext.current
    val screen = Size(constraints.maxWidth.toFloat(), constraints.maxHeight.toFloat())
    val key = "${photo.rel} ${photo.stamp}"
    // The grid's tile stands in until the photo is decoded.
    val fitted by produceState(model.pictures.kept(key) to false, key, screen) {
        model.pictures.fitted(file, constraints.maxWidth, constraints.maxHeight).let { value = (it ?: value.first) to true }
    }
    val zoom = rememberZoom(key, current, onZoomed)
    val (bitmap, decoded) = fitted
    var moves by remember(clip) { mutableStateOf(false) }
    val video = photo.mark == Mark.VIDEO
    fun shown(on: Size) = fitted.first?.let { Size(it.width.toFloat(), it.height.toFloat()).fitting(on) } ?: on
    // What a zoom shows sharper over the photo as it was decoded for the screen, and how far one goes.
    var sharp by remember(key, current) { mutableStateOf<Part?>(null) }
    var most by remember(key, current) { mutableFloatStateOf(MOST) }
    LaunchedEffect(key, current, screen) {
        if (!current || video) return@LaunchedEffect
        val parts = withContext(Dispatchers.IO) { runCatching { Parts(file) }.getOrNull() }
        if (parts == null) {
            snapshotFlow { zoom.value.scale > SHARP_FROM }.collectLatest { on -> sharp = if (on) model.pictures.sharp(file)?.let(::Part) else null }
        }
        parts?.use {
            most = maxOf(MOST, parts.size.width / parts.size.fitting(screen).width)
            snapshotFlow { zoom.value }.collectLatest { now ->
                if (now.scale == 1f || (fitted.first?.width ?: 0) >= parts.size.width) {
                    sharp = null
                    return@collectLatest
                }
                delay(RESTS)
                val on = shown(screen)
                val part = withContext(Dispatchers.IO) {
                    runCatching { parts.part(now.part(on, screen), on.width * now.scale / parts.size.width) }.getOrNull()
                }
                // Android may open a HEIC and still read no part of it, so that one is read whole too.
                sharp = part ?: sharp ?: model.pictures.sharp(file)?.let(::Part)
            }
        }
    }
    val gestures = if (video) {
        // Two fingers are no tap.
        Modifier.clickable(null, null, onClickLabel = if (player?.playing == true) "Pause" else null, onClick = onTap)
            .pointerInput(Unit) { zoomed({ false }) { _, _, _ -> } }
    } else {
        Modifier.zooms(key, zoom, ::shown, onTap, most = { most })
            .then(if (clip == null) Modifier else Modifier.pointerInput(clip) { rested { moves = it } })
    }
    Box(
        Modifier.fillMaxSize()
            .semantics {
                contentDescription = photo.rel.substringAfterLast('/')
                if (clip != null) {
                    customActions = listOf(CustomAccessibilityAction(if (moves) "Show the still" else "Play the clip") {
                        moves = !moves
                        true
                    })
                }
            }
            .then(gestures),
        contentAlignment = Alignment.Center,
    ) {
        if (bitmap == null && decoded && !video) Text("This phone cannot show this file", Modifier.comes(grow), color = Muted, style = MaterialTheme.typography.bodyMedium)
        Box(Modifier.fillMaxSize().zoomed(zoom, grow, ::shown), contentAlignment = Alignment.Center) {
            if (bitmap != null) {
                val whole = remember(bitmap) { Part(bitmap) }
                Canvas(Modifier.fillMaxSize()) { for (part in listOfNotNull(whole, sharp)) draw(part, shown(size)) }
            }
            val moving = if (moves && clip != null) {
                remember(clip) {
                    Player(context, clip, mutableStateOf(true), loops = true) { model.said("This phone cannot play the clip") }.apply { play() }
                }
            } else {
                player
            }
            if (moving != null) Frames(moving, bitmap?.run { width.toFloat() / height } ?: moving.ratio ?: 1f)
        }
        if (video && player?.playing != true) {
            IconButton(onPlay, Modifier.comes(grow).background(Shade, MaterialTheme.shapes.extraLarge)) {
                Icon(painterResource(R.drawable.ic_play), "Play", Modifier.size(32.dp), tint = Color.White)
            }
        }
    }
}

/** Draw [part] where it lies in a photo that takes [shown] in the middle, whose corner is on a whole pixel. */
private fun DrawScope.draw(part: Part, shown: Size) {
    val corner = corner(size, shown).round()
    translate(corner.x + part.at.left * shown.width, corner.y + part.at.top * shown.height) {
        scale(part.at.width * shown.width / part.picture.width, part.at.height * shown.height / part.picture.height, Offset.Zero) {
            drawImage(part.picture.asImageBitmap())
        }
    }
}

/**
 * How far a double tap zooms in, how far a pinch may, unless the photo has more pixels, and from
 * where a photo Android reads no parts of is decoded larger for it.
 */
private const val DOUBLE_TAP = 2.5f
private const val MOST = 8f
private const val SHARP_FROM = 1.2f

/** How long the fingers rest before the part on the screen is decoded. */
private const val RESTS = 120L

/** How far a second tap that stays down moves to zoom to twice or half as much. */
internal val Doubling = 100.dp

/** This size shrunk or grown to fit [screen]. */
internal fun Size.fitting(screen: Size): Size = this * minOf(screen.width / width, screen.height / height)

/** How a photo is zoomed, [offset] moving its middle from the screen's. */
internal data class Zoom(val scale: Float = 1f, val offset: Offset = Offset.Zero) {
    /**
     * Zoomed [by] as much again about [at], which stays under the fingers, and moved by [pan], a
     * photo that takes [shown] of the [screen] unzoomed never leaving a gap it could fill but for
     * its [rim], and [most] times as large at most.
     */
    fun by(by: Float, at: Offset, pan: Offset, shown: Size, screen: Size, rim: Float = 0f, most: Float = MOST): Zoom {
        val to = (scale * by).coerceIn(1f, most)
        val middle = Offset(screen.width / 2, screen.height / 2)
        val moved = at - middle - (at - middle - offset) * (to / scale) + pan
        val room = { of: Float, on: Float -> ((of * to - on) / 2 + rim).coerceAtLeast(0f) }
        val (x, y) = room(shown.width, screen.width) to room(shown.height, screen.height)
        return Zoom(to, Offset(moved.x.coerceIn(-x, x), moved.y.coerceIn(-y, y)))
    }

    /** Where a photo lies that takes [shown] of the [screen] unzoomed. */
    fun lies(shown: Size, screen: Size): Rect = (shown * scale).let { Rect(corner(screen, it) + offset, it) }

    /** What the [screen] shows of it, in fractions of the photo. */
    fun part(shown: Size, screen: Size): Rect {
        val now = lies(shown, screen)
        return Rect(
            maxOf(0f, -now.left / now.width),
            maxOf(0f, -now.top / now.height),
            minOf(1f, (screen.width - now.left) / now.width),
            minOf(1f, (screen.height - now.top) / now.height),
        )
    }
}

/** How the photo known by [key] is zoomed, told to [onZoomed] while it is the [current] one and fitted again once it is swiped away. */
@Composable
internal fun rememberZoom(key: Any, current: Boolean, onZoomed: (Boolean) -> Unit): MutableState<Zoom> {
    val zoom = remember(key) { mutableStateOf(Zoom()) }
    LaunchedEffect(current) { if (!current) zoom.value = Zoom() }
    LaunchedEffect(current, zoom.value.scale > 1f) { if (current) onZoomed(zoom.value.scale > 1f) }
    return zoom
}

/**
 * Change [zoom] by a pinch, a double tap, a second tap that stays down and moves, and a drag on the
 * photo known by [key], which takes what [shown] says of the screen unzoomed, keeps a [rim] around
 * it and gets [most] times as large. One finger does so only while it is [free] to.
 */
internal fun Modifier.zooms(
    key: Any,
    zoom: MutableState<Zoom>,
    shown: (screen: Size) -> Size,
    onTap: () -> Unit = {},
    rim: Float = 0f,
    most: () -> Float = { MOST },
    free: () -> Boolean = { true },
): Modifier {
    fun PointerInputScope.change(by: Float, at: Offset, pan: Offset = Offset.Zero) {
        val screen = size.toSize()
        zoom.value = zoom.value.by(by, at, pan, shown(screen), screen, rim, most())
    }
    // The taps see each finger first, so a second one that zooms drags nothing.
    return pointerInput(key) { zoomed({ zoom.value.scale > 1f && free() }) { by, at, pan -> change(by, at, pan) } }
        .pointerInput(key) {
            coroutineScope {
                tapped(
                    free,
                    onTap,
                    onTwice = {
                        val from = zoom.value
                        if (from.scale > 1f) zoom.value = Zoom() else change(DOUBLE_TAP, it)
                        launch { zoom.come(from) }
                    },
                    onSlide = { at, by -> change(2f.pow(by / Doubling.toPx()), at) },
                )
            }
        }
}

/** Come [from] there to where the photo is zoomed, unless something else zooms it meanwhile. */
private suspend fun MutableState<Zoom>.come(from: Zoom) {
    val to = value
    var last = from
    value = from
    animate(0f, 1f, animationSpec = moves()) { part, _ ->
        if (value != last) throw CancellationException()
        last = lerp(from, to, part)
        value = last
    }
}

/** Draw a photo as [zoom] says. */
internal fun Modifier.zoomed(zoom: State<Zoom>) = graphicsLayer {
    scaleX = zoom.value.scale
    scaleY = zoom.value.scale
    translationX = zoom.value.offset.x
    translationY = zoom.value.offset.y
}

/**
 * Report a tap once no second one follows, a second one as it lifts, and how far down one goes that
 * stays down and moves, each while the finger is [free].
 */
internal suspend fun PointerInputScope.tapped(
    free: () -> Boolean,
    onTap: () -> Unit,
    onTwice: (at: Offset) -> Unit,
    onSlide: (at: Offset, by: Float) -> Unit,
) = awaitEachGesture {
    awaitFirstDown()
    val up = waitForUpOrCancellation()?.takeIf { free() } ?: return@awaitEachGesture
    val second = withTimeoutOrNull(viewConfiguration.doubleTapTimeoutMillis) {
        // One that comes sooner than a finger can is the first bouncing.
        var down = awaitFirstDown()
        while (down.uptimeMillis < up.uptimeMillis + viewConfiguration.doubleTapMinTimeMillis) down = awaitFirstDown()
        down
    } ?: return@awaitEachGesture onTap()
    // Sideways it is left to the pager, or drags the photo.
    var sideways = false
    val slides = awaitTouchSlopOrCancellation(second.id) { change, _ ->
        val by = change.position - second.position
        sideways = sideways || !free() || abs(by.x) > abs(by.y)
        if (!sideways) change.consume()
    }
    when {
        slides != null -> drag(slides.id) {
            onSlide(second.position, it.positionChange().y)
            it.consume()
        }
        !sideways && free() && currentEvent.changes.all { it.changedToUp() } -> onTwice(second.position)
        else -> onTap()
    }
}

/**
 * Tell [onRest] while a finger rests on the photo. One that moves before that is left to the other
 * gestures, and so is a second tap, which zooms.
 */
private suspend fun PointerInputScope.rested(onRest: (Boolean) -> Unit) {
    var last = 0L
    awaitEachGesture {
        val down = awaitFirstDown()
        val second = down.uptimeMillis - last < viewConfiguration.doubleTapTimeoutMillis
        val stirred = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
            do {
                val event = awaitPointerEvent()
                last = event.changes[0].uptimeMillis
                val change = event.changes.singleOrNull()
                val still = change != null && change.pressed && !change.isConsumed &&
                    (change.position - down.position).getDistance() < viewConfiguration.touchSlop
            } while (still)
        }
        if (stirred == null && !second) holds(onRest)
    }
}

/** Tell [onHold] until every finger lifted, which do nothing else meanwhile. */
internal suspend fun AwaitPointerEventScope.holds(onHold: (Boolean) -> Unit) {
    onHold(true)
    try {
        do {
            val event = awaitPointerEvent()
            event.changes.forEach { it.consume() }
        } while (event.changes.any { it.pressed })
    } finally {
        onHold(false)
    }
}

/**
 * Report a pinch, and a drag of one finger while [free] says the photo is zoomed, else left to the
 * pager, and to [onEnd] how fast one went as it lifted.
 */
internal suspend fun PointerInputScope.zoomed(free: () -> Boolean, onEnd: (Velocity) -> Unit = {}, onZoom: (by: Float, at: Offset, pan: Offset) -> Unit) =
    awaitEachGesture {
        awaitFirstDown(requireUnconsumed = false)
        var moving = false
        var moved = Offset.Zero
        val speed = VelocityTracker()
        var fingers = 1
        do {
            val event = awaitPointerEvent()
            // Another finger may land on a button, which takes that alone.
            if (event.changes.any { it.isConsumed && !it.changedToDownIgnoreConsumed() }) return@awaitEachGesture
            // What is left of a pinch begins anew.
            if (event.changes.size != fingers) speed.resetTracking()
            fingers = event.changes.size
            event.changes.singleOrNull()?.let(speed::addPointerInputChange)
            val pan = event.calculatePan()
            moved += pan
            // A finger that only taps shakes a little.
            if (event.changes.size > 1 || free() && moved.getDistance() > viewConfiguration.touchSlop) moving = true
            if (moving && (event.changes.size > 1 || free())) {
                val at = event.calculateCentroid(useCurrent = false)
                if (at != Offset.Unspecified) onZoom(event.calculateZoom(), at, pan)
                event.changes.forEach { it.consume() }
            }
        } while (event.changes.any { it.pressed })
        if (moving) onEnd(speed.calculateVelocity())
    }

/** What [photo] says of itself, over it from the foot of the screen, with a tap on its place told to [onPlace]. */
@Composable
internal fun DetailsPanel(model: LibraryModel, photo: PhotoRow, onClose: () -> Unit, onPlace: (Place) -> Unit) {
    val details by produceState<Details?>(null, photo.rel) {
        // The place may be in the file of its partner alone.
        value = model.details(photo.rel)?.let { it.copy(place = it.place ?: photo.place) }
        // The reason is in the `Snackbar`, and a panel of nothing says less.
        if (value == null) onClose()
    }
    // Not before it is known how high it is.
    val shown = details ?: return
    Panel(onClose) { leave ->
        Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 24.dp)) {
            for ((what, said) in lines(photo.rel, shown)) Line(what, said, shown.place.takeIf { what == PLACE }?.let { { leave { onPlace(it) } } })
        }
    }
}

@Composable
private fun Line(what: String, said: String, onTap: (() -> Unit)?) =
    Column(Modifier.fillMaxWidth().then(if (onTap == null) Modifier else Modifier.clickable(role = Role.Button, onClick = onTap)).padding(horizontal = Gutter, vertical = 8.dp)) {
        Caption(what)
        Text(said, color = if (onTap == null) Color.Unspecified else MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.bodyLarge)
    }

/** What Details calls the place, which a tap shows on the map. */
private const val PLACE = "Place"

/** What Details lists of the photo at [rel], only what is known. */
internal fun lines(rel: String, details: Details): List<Pair<String, String>> = buildList {
    add("Name" to rel.substringAfterLast('/'))
    details.taken?.let {
        val taken = LocalDateTime.parse(it).format(DateTimeFormatter.ofLocalizedDateTime(FormatStyle.FULL, FormatStyle.MEDIUM))
        add("Taken" to taken)
    }
    listOf(details.camera, details.lens).filter { it.isNotEmpty() }.takeIf { it.isNotEmpty() }?.let { add("Camera" to it.joinToString("\n")) }
    listOfNotNull(
        details.exposureS?.let { if (it >= 0.3f) "${number(it)} s" else "1/${(1 / it).roundToInt()} s" },
        details.aperture?.let { "f/${number(it)}" },
        details.iso?.let { "ISO $it" },
        details.focalMm?.let { "${number(it)} mm" },
    ).takeIf { it.isNotEmpty() }?.let { add("Exposure" to it.joinToString("  ")) }
    val (width, height) = details.width.toInt() to details.height.toInt()
    val pixels = if (width > 0) "$width × $height  %.1f MP  ".format(Locale.getDefault(), width / 1e6 * height) else ""
    val bytes = details.size.toLong()
    add("Size" to pixels + if (bytes < 1_000_000) "${(bytes + 999) / 1000} kB" else "%.1f MB".format(Locale.getDefault(), bytes / 1e6))
    if ('/' in rel) add("Folder" to rel.substringBeforeLast('/'))
    details.place?.let { add(PLACE to "%.5f, %.5f".format(Locale.ROOT, it.lat, it.lon)) }
}

/** [value] with a decimal only where it has one, as cameras write it. */
private fun number(value: Float): String =
    if (value == value.roundToInt().toFloat()) "${value.roundToInt()}" else "%.1f".format(Locale.getDefault(), value)
