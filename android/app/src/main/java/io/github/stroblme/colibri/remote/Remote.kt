package io.github.stroblme.colibri.remote

import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.sun.jna.Memory
import com.sun.jna.Pointer
import io.github.stroblme.colibri.Native
import io.github.stroblme.colibri.failure
import io.github.stroblme.colibri.ffi.AfFrame
import io.github.stroblme.colibri.ffi.CameraEvent
import io.github.stroblme.colibri.ffi.CameraKey
import io.github.stroblme.colibri.ffi.CameraSession
import io.github.stroblme.colibri.ffi.Choice
import io.github.stroblme.colibri.ffi.Setting
import io.github.stroblme.colibri.ffi.Trust
import io.github.stroblme.colibri.ffi.cameraAnswers
import io.github.stroblme.colibri.ffi.cameraKey
import java.io.File
import java.net.InetSocketAddress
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
import kotlinx.coroutines.withContext

/** What a session logs in with. The camera's key is trusted in [known] under [name], and [remember] keeps the password. */
class Login(val name: String, val address: String, val user: String, val password: String, val known: String, val remember: Boolean)

/** Where the camera remembered is now. */
sealed interface Place {
    data class At(val address: String) : Place

    /** It answers nowhere, and with no [network] there was nowhere to look. */
    data class Nowhere(val network: Boolean) : Place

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

    /** The library's own, kept until it ended and no shot waits. */
    private var session: CameraSession? = null

    /** What the session logs in with, and what the last one that was up did, whose password the next one takes. */
    private var trying: Login? = null
    private var login: Login? = null

    /** The name of the library the shots land in. */
    var library = ""
        private set

    /** The Camera screen is in front, which says by itself how it stands. */
    var front = false

    /** The live view's newest picture, `null` while none comes. */
    var live by mutableStateOf<Live?>(null)
        private set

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

    /** Forget the camera with its key and its password, so the next connection compares the fingerprint again. */
    fun forget() {
        store.forget()
        login = null
        _state.update { it.copy(camera = null, why = null) }
    }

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
        val hosts = search()
        hosts.orEmpty().map { async { it.takeIf(::shows) } }.awaitAll().firstNotNullOfOrNull { it }
            ?.let { return@withContext Place.At(it) }
        val last = InetSocketAddress(camera.address.substringBefore(':'), camera.address.substringAfter(':', "22").toInt())
        val key = if (near && answers(last)) runCatching { cameraKey(known, camera.name, camera.address) }.getOrNull() else null
        (key?.trust as? Trust.Changed)?.let { Place.Changed(camera.address, key, it.v1) } ?: Place.Nowhere(network = hosts != null)
    }

    /** Start a session as [login] says, whose shots land in the library at [root], in the foreground of [context]. */
    fun connect(context: Context, root: String, login: Login) {
        if (_state.value.link != Link.Down) return
        trying = login
        library = File(root).name
        _state.update { it.copy(link = Link.Connecting, why = null, newest = null) }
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

    /** Let go of the camera and, for good, of the shots that wait. */
    fun leave() {
        end()
        if (_state.value.waiting != null) core { giveUp() }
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
    fun seen() = _state.update { it.copy(why = null) }

    fun said(message: String?) = _state.update { it.copy(message = message) }

    /** Take in what [s] tells for as long as it is the session. */
    private fun listen(s: CameraSession) = scope.launch {
        while (session === s) {
            val batch = withContext(Dispatchers.IO) { runCatching { s.nextEvents(500u) } }.getOrElse {
                hear(CameraEvent.Ended(failure("Cannot follow the camera", it)))
                break
            }
            batch.forEach(::hear)
        }
    }

    private fun hear(event: CameraEvent) {
        val before = _state.value
        _state.update { it.heard(event) }
        when (event) {
            CameraEvent.Frame -> frames.trySend(Unit)
            CameraEvent.Stalled -> live = null
            is CameraEvent.Connected -> keep(event.name)
            is CameraEvent.Ended -> live = null
            is CameraEvent.Waiting -> {
                // A try failed again, or a shot is the first to wait while no screen of the camera says so.
                val failed = if (before.waiting == null) !front else event.shots <= before.waiting.shots
                if (event.shots > 0u && failed) said(event.why)
            }
            else -> {}
        }
        if (_state.value.done) {
            session?.let { scope.launch(Dispatchers.IO) { it.close() } }
            session = null
        }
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
}
