package io.github.stroblme.colibri.remote

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.util.Log
import android.util.LruCache
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.core.graphics.blue
import androidx.core.graphics.green
import androidx.core.graphics.red
import com.sun.jna.Memory
import com.sun.jna.Pointer
import io.github.stroblme.colibri.Native
import io.github.stroblme.colibri.failure
import io.github.stroblme.colibri.ffi.AfFrame
import io.github.stroblme.colibri.ffi.CameraEvent
import io.github.stroblme.colibri.ffi.CameraKey
import io.github.stroblme.colibri.ffi.CameraSession
import io.github.stroblme.colibri.ffi.CardShot
import io.github.stroblme.colibri.ffi.Choice
import io.github.stroblme.colibri.ffi.Setting
import io.github.stroblme.colibri.ffi.Trust
import io.github.stroblme.colibri.ffi.cameraAnswers
import io.github.stroblme.colibri.ffi.cameraKey
import java.io.File
import java.net.InetSocketAddress
import java.nio.ByteBuffer
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** What a session logs in with. The camera's key is trusted in [known] under [name], and [remember] keeps the password. */
class Login(val name: String, val address: String, val user: String, val password: String, val known: String, val remember: Boolean)

/** Where the camera remembered is now. */
sealed interface Place {
    data class At(val address: String) : Place

    data object Nowhere : Place

    /** The [key] at the [address] it answered at last is not the one trusted, whose fingerprint is [before]. */
    data class Changed(val address: String, val key: CameraKey, val before: String) : Place
}

/** A live-view picture with the camera's AF frames, which are green while it has focus. */
class Live(val image: ImageBitmap, val af: List<AfFrame>, val focused: Boolean)

/**
 * The remote control of the one camera remembered. It outlives every screen, as the session goes on
 * in the background ([RemoteService]) and the shots that could not land lie in its memory alone.
 * Everything here runs on the main thread, and what blocks is called off it.
 */
object Remote {
    private val _state = MutableStateFlow(RemoteState())
    val state: StateFlow<RemoteState> = _state.asStateFlow()

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var store: Store

    /** The library's own, kept until it ended, no shot waits and nothing is left to fetch. */
    private var session: CameraSession? = null

    /** What the session logs in with, and what the last one that was up did, whose password the next one takes. */
    private var trying: Login? = null
    private var login: Login? = null

    /** The library the shots land in, and its name. */
    private var root = ""
    val library get() = File(root).name

    /** The Camera screen is in front, which says by itself how it stands. */
    var front = false

    /** The live view's newest picture, `null` while none comes. */
    var live by mutableStateOf<Live?>(null)
        private set

    /** The previews of the card's photos that came, the small ones and those of the photos opened last. */
    private val small = object : LruCache<String, Bitmap>(SMALL_BYTES) {
        override fun sizeOf(key: String, value: Bitmap) = value.allocationByteCount
    }
    private val large = LruCache<String, Bitmap>(LARGE)

    /** Moves as one comes, for whoever draws them. */
    private var arrivals by mutableIntStateOf(0)

    /** The photo on the card whose large preview is on its way. */
    var awaited by mutableStateOf<UInt?>(null)
        private set

    /** Held by each reading of the card's photos, so none is taken in twice. */
    private val reading = Mutex()

    /** Told as a picture waits in the core, which holds the newest alone. */
    private val frames = Channel<Unit>(Channel.CONFLATED)

    /** Read what is kept of the camera, before anything else here is called. */
    fun load(context: Context) {
        if (::store.isInitialized) return
        store = Store(context.applicationContext)
        _state.update { it.copy(camera = store.camera()) }
    }

    /** The keys trusted. */
    fun known(): String = store.known()

    /** What the next session on [camera] at [address] logs in with, or `null` where its password has to be typed. */
    suspend fun login(camera: Kept, address: String): Login? {
        val password = login?.password ?: withContext(Dispatchers.IO) { store.password() } ?: return null
        return Login(camera.name, address, camera.user, password, store.known(), login?.remember ?: true)
    }

    /** Forget the camera with its key and its password, so the next connection compares the fingerprint again, once the user is [sure] where something is left to fetch from it. */
    fun forget(sure: Boolean = false) {
        if (_state.value.fetch != null) {
            if (!sure) return _state.update { it.copy(forgetting = true) }
            stopFetch()
        }
        store.forget()
        login = null
        _state.update { it.copy(camera = null, broke = null) }
    }

    /** The question about it was answered. */
    fun asked() = _state.update { it.copy(forgetting = false) }

    /**
     * Look for [camera] on the Wi-Fi and the hotspot, first where it answered last if that is there,
     * so nothing goes to a VPN or the mobile network unasked. Only the key tells it from other hosts,
     * none of which hears more than the start of an SSH connection.
     */
    suspend fun find(camera: Kept): Place = withContext(Dispatchers.IO) {
        val known = store.known()
        fun shows(address: String) = cameraAnswers(known, camera.name, address)
        val near = camera.address.substringBefore(':') in around()
        if (near && shows(camera.address)) return@withContext Place.At(camera.address)
        answering().map { async { it.takeIf(::shows) } }.awaitAll().firstNotNullOfOrNull { it }
            ?.let { return@withContext Place.At(it) }
        val last = InetSocketAddress(camera.address.substringBefore(':'), camera.address.substringAfter(':', "22").toInt())
        val key = if (near && answers(last)) runCatching { cameraKey(known, camera.name, camera.address) }.getOrNull() else null
        (key?.trust as? Trust.Changed)?.let { Place.Changed(camera.address, key, it.v1) } ?: Place.Nowhere
    }

    /** Start a session as [login] says, whose shots land in the library at [root], in the foreground of [context]. */
    fun connect(context: Context, root: String, login: Login) {
        if (_state.value.link != Link.Down) return
        trying = login
        // Another library was opened where nobody was asked, as after the folder of the last one was
        // gone, so what is left to fetch for that one stays on the card.
        if (root != this.root && _state.value.waiting == null) letGo()
        this.root = root
        _state.update { it.copy(link = Link.Connecting, broke = null, newest = null) }
        val s = session ?: CameraSession(root).also {
            session = it
            listen(it)
        }
        context.startForegroundService(Intent(context, RemoteService::class.java))
        scope.launch {
            withContext(Dispatchers.IO) { runCatching { s.connect(login.known, login.name, login.address, login.user, login.password) } }
                .onFailure { hear(CameraEvent.Ended(failure("Cannot connect the camera", it))) }
        }
    }

    /** Let go of the camera, once every shot it handed over has landed or waits. */
    fun end() {
        if (_state.value.link !in setOf(Link.Connecting, Link.Up)) return
        _state.update { it.copy(link = Link.Ending) }
        session?.end()
    }

    /** Let go of the camera and, for good, of the shots that wait and of what is still to fetch. */
    fun leave() {
        end()
        if (_state.value.waiting != null) core { giveUp() }
        if (_state.value.fetch != null) {
            stopFetch()
            _state.update { it.copy(fetch = null) }
        }
    }

    /** Let the session go with all it holds. */
    private fun letGo() {
        session?.let { scope.launch(Dispatchers.IO) { it.close() } }
        session = null
        _state.update { it.copy(fetch = null) }
    }

    /** Try to land the shots that wait again. */
    fun tryAgain() = core { tryAgain() }

    /** Call [what] of the session off the main thread, as it writes files. */
    private fun core(what: CameraSession.() -> Unit) {
        val s = session ?: return
        scope.launch(Dispatchers.IO) { runCatching { s.what() }.onFailure { Log.w(Native.TAG, "the camera's session", it) } }
    }

    // The session is only told these, so they are asked in order from the main thread.
    fun shoot() = session?.shoot()
    fun focusAt(at: Offset) = session?.focusAt(at.x.toDouble(), at.y.toDouble())
    fun cancelPoint() = session?.cancelPoint()

    /** Have the live view fetched, or not, with the last picture gone. */
    fun live(on: Boolean) {
        session?.live(on)
        if (!on) live = null
    }

    /** Open the camera's card and list its photos anew. */
    fun openCard() {
        _state.update { it.copy(card = Card()) }
        session?.openCard()
    }

    /** The card's photos show no more, while a fetch goes on. */
    fun closeCard() {
        previews(emptyList())
        largePreview(null)
        _state.update { it.copy(card = null) }
    }

    /** List the card on, or try again where that failed. */
    fun moreShots() {
        val card = _state.value.card ?: return
        if (card.listing || card.end) return
        _state.update { it.copy(card = card.copy(listing = true, problem = null)) }
        session?.moreShots()
    }

    /** Take in the photos listed since, or all of them [again] after the library changed, as [read] marks those it has but for the first few. */
    suspend fun list(again: Boolean, read: suspend (CameraSession, Int) -> List<CardShot>?): Unit = reading.withLock {
        val s = session ?: return
        val before = _state.value.card ?: return
        if (again && before.listed.isEmpty()) return
        val shots = read(s, if (again) 0 else before.listed.size) ?: if (again) return else emptyList()
        val card = withContext(Dispatchers.Default) { before.with(if (again) shots else before.listed + shots) }
        _state.update {
            // Opened anew meanwhile, it is read again.
            val now = it.card?.takeIf { now -> now.opened == before.opened } ?: return@update it
            it.copy(card = now.copy(listed = card.listed, shots = card.shots, cells = card.cells, listing = again && now.listing))
        }
    }

    /** Have the small previews of [shots] made that did not come yet, and of no others. */
    fun previews(shots: List<CardShot>) = session?.previews(shots.filter { small[it.key] == null }.map { it.number })

    /** Have the large preview of [shot] made unless it came before, or none any more. */
    fun largePreview(shot: CardShot?) {
        awaited = shot?.takeIf { large[it.key] == null }?.number
        session?.largePreview(awaited)
    }

    /** The preview of [shot], the large one where it is wanted and there, read where it is drawn. */
    fun preview(shot: CardShot, larger: Boolean = false): Bitmap? {
        arrivals
        return large[shot.key].takeIf { larger } ?: small[shot.key]
    }

    /** What a photo on the card is known by as long as the session lasts. */
    private val CardShot.key get() = "$number $taken"

    /** Keep the preview [bytes] of the photo of this [number] among the [small] or the [large] ones, unless this phone cannot read it. */
    private fun take(number: UInt, bytes: ByteArray, kept: LruCache<String, Bitmap>) {
        val shot = _state.value.card?.listed?.find { it.number == number }
        scope.launch {
            val picture = shot?.let { withContext(Dispatchers.Default) { picture(bytes, it.shape) } }
            if (picture != null) kept.put(shot.key, picture)
            if (kept === large && awaited == number) awaited = null
            arrivals++
        }
    }

    /** The photo of [shape] in the preview [bytes], without what the camera filled it up with. */
    private fun picture(bytes: ByteArray, shape: Float): Bitmap? = runCatching {
        val whole = ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(bytes))) { decoder, _, _ ->
            // Its pixels are looked at.
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
        }
        val at = bare(whole.width, whole.height, shape) { x, y -> whole.getPixel(x, y).run { maxOf(red, green, blue) < BLACK } }
        Bitmap.createBitmap(whole, at.left, at.top, at.width, at.height)
    }.getOrNull()

    /** Fetch the JPEGs of [shots] into the library, after those asked for before. */
    fun fetch(shots: List<CardShot>) = session?.fetch(shots.map { it.number })

    /** Stop the fetch, or let go of what is left of it, which waits for a photo that is being saved. */
    fun stopFetch() = core { stopFetch() }

    /** Ask the camera for [value] of [setting], which shows as asked until the camera reports it, for five seconds at most. */
    fun pick(setting: Setting, value: Choice) {
        if (value == setting.current) return _state.update { it.copy(picks = it.picks - setting.code) }
        val pick = Pick(setting.code, value)
        _state.update { it.picked(pick) }
        session?.set(setting.code, value.value)
        scope.launch {
            delay(PENDING_MS)
            _state.update { it.gaveUp(pick) }
        }
    }

    /** Why there is no session was read. */
    fun seen() = _state.update { it.copy(broke = null) }

    fun said(message: String?) = _state.update { it.copy(message = message) }

    /** Take in what [s] tells for as long as it is the session. */
    private fun listen(s: CameraSession) = scope.launch {
        while (session === s) {
            val batch = withContext(Dispatchers.IO) { runCatching { s.nextEvents(500u) } }
            // Another library's took its place meanwhile.
            if (session !== s) break
            batch.onSuccess { it.forEach(::hear) }.onFailure {
                hear(CameraEvent.Ended(failure("Cannot follow the camera", it)))
                return@launch
            }
        }
    }

    private fun hear(event: CameraEvent) {
        val before = _state.value
        _state.update { it.heard(event) }
        when (event) {
            CameraEvent.Frame -> frames.trySend(Unit)
            CameraEvent.Stalled -> live = null
            is CameraEvent.Connected -> keep(event.name)
            is CameraEvent.Ended -> {
                live = null
                awaited = null
                small.evictAll()
                large.evictAll()
            }
            is CameraEvent.Preview -> take(event.number, event.picture, small)
            is CameraEvent.LargePreview -> take(event.number, event.picture, large)
            is CameraEvent.Waiting -> {
                // A try failed again, or a shot is the first to wait while no screen of the camera says so.
                val failed = if (before.waiting == null) !front else event.shots <= before.waiting.shots
                if (event.shots > 0u && failed) said(event.why)
            }
            else -> {}
        }
        if (_state.value.run { done && fetch == null }) letGo()
    }

    /** Remember the camera logged in to, which calls itself [name]. */
    private fun keep(name: String) {
        val login = trying ?: return
        this.login = login
        val camera = Kept(login.name, login.address, name.removePrefix("Sony Corporation "), login.user)
        _state.update { it.copy(camera = camera) }
        scope.launch {
            withContext(Dispatchers.IO) {
                runCatching { store.keep(camera, login.known, login.password.takeIf { login.remember }) }
            }.onFailure { said(failure("Cannot remember the camera", it)) }
        }
    }

    /**
     * Show the live view for as long as this runs. A picture is taken from the core only once the
     * one before was drawn, so what came meanwhile was replaced there, and none ever queues.
     */
    suspend fun show() {
        // The one on screen and the one being decoded, which take turns.
        var spare: ImageBitmap? = null
        var room = Memory(1L shl 20)
        // One may wait that nobody was told of any more.
        frames.trySend(Unit)
        for (frame in frames) {
            val s = session ?: continue
            val taken = withContext(Dispatchers.Default) {
                val frame = runCatching { s.frame(Pointer.nativeValue(room).toULong(), room.size().toULong()) }.getOrNull() ?: return@withContext null
                if (frame.len.toLong() > room.size()) {
                    room = Memory(frame.len.toLong() * 2)
                    return@withContext null
                }
                val jpeg = room.getByteArray(0, frame.len.toInt())
                decode(jpeg, spare)?.let { Live(it, frame.af, frame.focused) }
            } ?: continue
            spare = live?.image
            live = taken
            withFrameNanos {}
        }
    }

    /** The picture of [jpeg], in the memory of [spare] where it fits. */
    private fun decode(jpeg: ByteArray, spare: ImageBitmap?): ImageBitmap? {
        fun into(spare: ImageBitmap?) = BitmapFactory.decodeByteArray(
            jpeg, 0, jpeg.size,
            BitmapFactory.Options().apply {
                inMutable = true
                inBitmap = spare?.asAndroidBitmap()
            },
        )
        return runCatching { into(spare) }.getOrElse { into(null) }?.asImageBitmap()
    }

    /** How long the camera has to report a value picked, as on the desktop. */
    private const val PENDING_MS = 5000L

    /** How much the small previews may hold, some 900 of them, and how many large ones are kept, 7 MB each. */
    private const val SMALL_BYTES = 64 shl 20
    private const val LARGE = 4

    /** What a black pixel stays below in a JPEG. */
    private const val BLACK = 24
}
