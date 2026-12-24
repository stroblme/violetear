package io.github.stroblme.colibri.ui

import android.Manifest.permission.POST_NOTIFICATIONS
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedSecureTextField
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.failure
import io.github.stroblme.colibri.ffi.CameraKey
import io.github.stroblme.colibri.ffi.Trust
import io.github.stroblme.colibri.ffi.cameraKey
import io.github.stroblme.colibri.ffi.isMacAddress
import io.github.stroblme.colibri.ffi.trustCamera
import io.github.stroblme.colibri.remote.Found
import io.github.stroblme.colibri.remote.Kept
import io.github.stroblme.colibri.remote.Link
import io.github.stroblme.colibri.remote.Login
import io.github.stroblme.colibri.remote.Obstacle
import io.github.stroblme.colibri.remote.Place
import io.github.stroblme.colibri.remote.Remote
import io.github.stroblme.colibri.remote.RemoteState
import io.github.stroblme.colibri.remote.obstacle
import io.github.stroblme.colibri.remote.search
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The pages on the way to a camera, the first of which names the one remembered or looks for one. */
private sealed interface Stage {
    data object Find : Stage

    /** Nobody compared the [key] at [address] yet. */
    class Compare(val address: String, val key: CameraKey) : Stage

    /** The key at [address] is trusted under [name] in [known], and the user and the password are asked for. */
    class LogIn(val name: String, val address: String, val known: String) : Stage

    /** The [key] at [address] is not the one trusted before, whose fingerprint is [before]. */
    class Changed(val address: String, val key: CameraKey, val before: String) : Stage
}

/**
 * The look for [camera], or for any where none is remembered. It outlives the page that shows it, so
 * whoever comes back from a fingerprint finds what was found.
 */
private class Look(private val camera: Kept?) {
    /** How often it was asked for, each time in place of the one before. */
    var asked by mutableIntStateOf(0)
        private set

    /** It is under way, as it is from the start. */
    var under by mutableStateOf(true)
        private set

    /** What stood in the way of it. */
    var obstacle by mutableStateOf<Obstacle?>(null)

    /** Where [camera] is, as far as it was looked for. */
    var place by mutableStateOf<Place?>(null)

    /** What answered where no camera is remembered. */
    var found by mutableStateOf<Found?>(null)
        private set

    /** It came to no camera so far. */
    val missed get() = if (camera == null) found?.cameras.isNullOrEmpty() else place == null || place == Place.Nowhere

    fun again() {
        under = true
        asked++
    }

    suspend fun run() {
        obstacle = obstacle()
        if (camera == null) {
            found = null
            if (obstacle == null) found = search()
        } else {
            place = if (obstacle == null) Remote.find(camera) else Place.Nowhere
        }
        under = false
    }
}

/** The way to the camera remembered, or to one that is not known yet. */
@Composable
fun ConnectScreen(state: RemoteState, root: String, snackbar: SnackbarHostState, onClose: () -> Unit) {
    val context = LocalContext.current
    var step by remember { mutableStateOf<Stage>(Stage.Find) }
    val address = rememberTextFieldState()
    val look = remember(state.camera?.name) { Look(state.camera) }
    LaunchedEffect(look, look.asked) { if (look.asked > 0) look.run() }
    // Again on each return without a camera, as the hotspot may be on by now or the camera.
    LifecycleResumeEffect(look) {
        if (step == Stage.Find && look.missed) look.again()
        onPauseOrDispose {}
    }
    fun back() {
        // The camera remembered may be elsewhere by now, or itself again.
        if (state.camera != null) look.again()
        step = Stage.Find
        Remote.end()
        Remote.seen()
    }
    when (val now = step) {
        Stage.Find -> FindPage(state, look, address, snackbar, onStep = { step = it }, onConnect = { Remote.connect(context, root, it) }, onClose)
        is Stage.Compare -> FormPage("Compare the fingerprint", snackbar, ::back, foot = {
            Go("It matches") { step = Stage.LogIn(now.address, now.address, trustCamera(Remote.known(), now.address, now.key.key)) }
        }) {
            Said("Go on only where it matches the fingerprint under Access Authen. Info on the camera.")
            Fingerprint(now.address, now.key.fingerprint)
        }
        is Stage.Changed -> FormPage("The camera's key changed", snackbar, ::back, foot = {
            Go("Forget the camera") {
                Remote.forget()
                step = Stage.Find
            }
        }) {
            Said(
                "The camera at ${now.address} shows another key than the one trusted before, so Colibri does not connect and has sent it nothing. " +
                    "Someone on the network may pose as the camera, or the camera was reset.\n\n" +
                    "Where the new fingerprint matches the one under Access Authen. Info on the camera, forget the camera and connect again.",
            )
            Fingerprint("New", now.key.fingerprint)
            Fingerprint("Trusted before", now.before)
        }
        is Stage.LogIn -> LogInPage(state, now, snackbar, ::back) { Remote.connect(context, root, it) }
    }
}

/** The camera remembered with where it is, or what a first connection needs and the hosts found. */
@Composable
private fun FindPage(
    state: RemoteState,
    look: Look,
    address: TextFieldState,
    snackbar: SnackbarHostState,
    onStep: (Stage) -> Unit,
    onConnect: (Login) -> Unit,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val camera = state.camera
    val typed = address.text.trim().toString()
    /** The key at an address is asked for. */
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    /** What was typed as Connect was tapped, which waits for [look] until something else is typed. */
    var wanted by remember { mutableStateOf<String?>(null) }

    suspend fun enter(camera: Kept, address: String) =
        Remote.login(camera, address)?.let(onConnect) ?: onStep(Stage.LogIn(camera.name, address, Remote.known()))

    /** Read the key at [address], which nobody is logged in for. */
    fun check(address: String) = scope.launch {
        busy = true
        problem = null
        wanted = null
        withContext(Dispatchers.IO) { runCatching { cameraKey(Remote.known(), camera?.name ?: address, address) } }
            .onSuccess {
                when (val trust = it.trust) {
                    is Trust.Changed -> onStep(Stage.Changed(address, it, trust.v1))
                    Trust.Known -> if (camera != null) {
                        look.place = Place.At(address)
                        enter(camera, address)
                    }
                    Trust.New -> onStep(Stage.Compare(address, it))
                }
            }
            .onFailure { if (obstacle() == Obstacle.Barred) look.obstacle = Obstacle.Barred else problem = failure("Cannot reach the camera at $address", it) }
        busy = false
    }

    LaunchedEffect(wanted, typed, look.under) {
        val still = wanted == typed
        if (wanted == null || still && look.under) return@LaunchedEffect
        wanted = null
        if (!still) return@LaunchedEffect
        when (val at = look.place) {
            // Not in here, as this ends with the next change of what it waits for.
            is Place.At -> if (camera != null) scope.launch { enter(camera, at.address) }
            is Place.Changed -> onStep(Stage.Changed(at.address, at.key, at.before))
            // Which camera it is only the fingerprint tells.
            else -> look.found?.cameras?.singleOrNull()?.let { check(it) }
        }
    }

    val lost = look.place == Place.Nowhere
    // Never closed under what is typed.
    val field = camera == null || lost || typed.isNotEmpty()
    val linking = state.link != Link.Down || wanted != null
    val barred = look.obstacle == Obstacle.Barred
    fun go() {
        if (typed.isNotEmpty() && !isMacAddress(typed)) {
            check(typed)
        } else {
            problem = null
            // With nothing typed, the cameras found are there to choose from.
            if (camera != null || typed.isNotEmpty()) wanted = typed
            if (field && !look.under) look.again()
        }
    }
    FormPage("Camera", snackbar, onClose, foot = {
        Problem(problem ?: state.why?.let { if (state.dropped) "The camera went away. $it" else it })
        Busy(busy || linking || look.under)
        if (field) {
            OutlinedTextField(
                address,
                Modifier.fillMaxWidth().padding(bottom = 16.dp),
                enabled = !busy && state.link == Link.Down,
                label = { Text("IP address or MAC address") },
                lineLimits = TextFieldLineLimits.SingleLine,
                keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Go),
                onKeyboardAction = { if (typed.isNotEmpty()) go() },
            )
        }
        // One runs already where nothing is typed.
        val searching = camera == null && typed.isEmpty() && look.under
        val label = when {
            barred -> "Open the phone's settings"
            searching -> "Searching…"
            camera == null && typed.isEmpty() -> "Search again"
            state.dropped && state.why != null -> "Reconnect"
            else -> "Connect"
        }
        Go(label, enabled = barred || !busy && !linking && !searching) { if (barred) context.openAppPage() else go() }
        // The camera may show another password by now, as after it was reset.
        if (camera != null && state.why != null && !state.dropped) {
            TextButton(
                { onStep(Stage.LogIn(camera.name, (look.place as? Place.At)?.address ?: camera.address, Remote.known())) },
                Modifier.fillMaxWidth().height(48.dp),
                enabled = !linking,
            ) { Text("Type the password again") }
        }
    }) {
        Waiting(state)
        val stands = when (look.obstacle) {
            Obstacle.Barred -> BARRED
            Obstacle.Offline -> OFFLINE
            null -> null
        }
        if (camera == null) {
            if (!barred) {
                Caption("On the camera", Modifier.padding(horizontal = Gutter))
                Said(
                    "Turn on PC Remote in the Network menu with Access Authen. on, and take out the USB cable, as the camera answers over Wi-Fi only then. " +
                        "It has to be on the same Wi-Fi as this phone or on this phone's hotspot.",
                )
            }
            if (stands != null) Said(stands, Modifier.padding(top = if (barred) 8.dp else 24.dp))
            look.found?.let { found ->
                if (found.cameras.isNotEmpty()) Caption("Found on this network", Modifier.padding(start = Gutter, end = Gutter, top = 24.dp))
                for (host in found.cameras) Host("Sony camera", host, enabled = !busy) { check(host) }
                if (found.cameras.isEmpty()) {
                    Said(NONE, Modifier.padding(top = 24.dp))
                    if (found.others.isNotEmpty()) Caption("These answer but may not be a camera", Modifier.padding(start = Gutter, end = Gutter, top = 24.dp))
                    for (host in found.others) Host(host, null, enabled = !busy) { check(host) }
                }
            }
        } else {
            ListItem(
                headlineContent = { Text(camera.model) },
                supportingContent = {
                    Text(
                        if (look.under) "Looking for it…" else when (val at = look.place) {
                            is Place.At -> "At ${at.address}"
                            is Place.Changed -> "It shows another key"
                            else -> "Not found"
                        },
                    )
                },
                leadingContent = { CameraIcon() },
                trailingContent = { Action(R.drawable.ic_delete, "Forget the camera", enabled = !linking) { Remote.forget() } },
                colors = flatRow(),
            )
            if (lost && !look.under) Said(stands ?: LOST, Modifier.padding(top = 8.dp))
        }
    }
}

/** A row for the host at an address, which [onClick] asks for its key. */
@Composable
private fun Host(name: String, address: String?, enabled: Boolean, onClick: () -> Unit) = ListItem(
    headlineContent = { Text(name) },
    supportingContent = address?.let { { Text(it) } },
    leadingContent = if (address == null) null else ({ CameraIcon() }),
    colors = flatRow(),
    modifier = Modifier.clickable(enabled, role = Role.Button, onClick = onClick),
)

private const val NONE = "No camera was found on this network. If it is there, type the IP address it shows under Display Wi-Fi Info."
private const val LOST =
    "It answers neither where it was last nor elsewhere on this network. " +
        "Turn it on with PC Remote, or type the IP address it shows under Display Wi-Fi Info."
private const val OFFLINE = "This phone uses no Wi-Fi and its hotspot is off, or a VPN stands in the way."
private const val BARRED =
    "Colibri may not use the network, so it cannot reach a camera. Allow Network under Permissions on its page in the phone's settings. " +
        "Where there is no such switch, a restart of the phone may help."

/** Ask for the user and the password the camera shows, and [onConnect] with them. */
@Composable
private fun LogInPage(state: RemoteState, step: Stage.LogIn, snackbar: SnackbarHostState, onClose: () -> Unit, onConnect: (Login) -> Unit) {
    val context = LocalContext.current
    val user = rememberTextFieldState(state.camera?.user.orEmpty())
    val password = rememberTextFieldState()
    var remember by remember { mutableStateOf(true) }
    val idle = state.link == Link.Down
    val filled = user.text.isNotBlank() && password.text.isNotEmpty()
    fun go() = onConnect(Login(step.name, step.address, user.text.trim().toString(), password.text.toString(), step.known, remember))
    // The session is told of in a notification, which it does without where it is not allowed.
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { go() }
    fun connect() {
        val quiet = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && context.checkSelfPermission(POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        if (quiet) ask.launch(POST_NOTIFICATIONS) else go()
    }
    FormPage("Log in", snackbar, onClose, foot = {
        Problem(state.why)
        Busy(!idle)
        Go("Connect", enabled = idle && filled, ::connect)
    }) {
        Said("Access Authen. Info on the camera shows its user and password.")
        OutlinedTextField(
            user,
            Modifier.fillMaxWidth().padding(start = Gutter, end = Gutter, top = 16.dp),
            enabled = idle,
            label = { Text("User") },
            lineLimits = TextFieldLineLimits.SingleLine,
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Next),
        )
        OutlinedSecureTextField(
            password,
            Modifier.fillMaxWidth().padding(start = Gutter, end = Gutter, top = 8.dp),
            enabled = idle,
            label = { Text("Password") },
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
            onKeyboardAction = { if (idle && filled) connect() },
        )
        ListItem(
            headlineContent = { Text("Remember the password") },
            supportingContent = { Text("It is kept encrypted on this phone") },
            trailingContent = { Switch(remember, onCheckedChange = null, enabled = idle) },
            colors = flatRow(),
            modifier = Modifier.padding(top = 8.dp).toggleable(remember, enabled = idle, role = Role.Switch) { remember = it },
        )
    }
}

/** A page of the way with its text at the top and what it asks for near the thumb, over the keyboard. */
@Composable
private fun FormPage(title: String, snackbar: SnackbarHostState, onClose: () -> Unit, foot: @Composable () -> Unit, text: @Composable ColumnScope.() -> Unit) {
    BackHandler(onBack = onClose)
    Surface {
        Column(Modifier.fillMaxSize().safeDrawingPadding()) {
            ScreenBar(title) { Action(R.drawable.ic_close, "Close", onClick = onClose) }
            Box(Modifier.weight(1f)) {
                Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(vertical = 8.dp), content = text)
                SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter))
            }
            Column(Modifier.fillMaxWidth().padding(Gutter)) { foot() }
        }
    }
}

@Composable
private fun Said(text: String, modifier: Modifier = Modifier) =
    Text(text, modifier.padding(horizontal = Gutter), style = MaterialTheme.typography.bodyLarge)

@Composable
private fun Go(label: String, enabled: Boolean = true, onClick: () -> Unit) =
    Button(onClick, Modifier.fillMaxWidth().height(48.dp), enabled) { Text(label) }

@Composable
private fun Problem(why: String?) {
    if (why != null) Text(why, Modifier.padding(bottom = 16.dp), color = MaterialTheme.colorScheme.error)
}

/** A bar while something is under way, whose room stays when it goes. */
@Composable
private fun Busy(on: Boolean) = Box(Modifier.fillMaxWidth().height(12.dp)) { if (on) LinearProgressIndicator(Modifier.fillMaxWidth()) }

@Composable
private fun Fingerprint(what: String, print: String) {
    Caption(what, Modifier.padding(start = Gutter, end = Gutter, top = 24.dp, bottom = 8.dp))
    Text(print, Modifier.padding(horizontal = Gutter), style = MaterialTheme.typography.titleLarge, fontFamily = FontFamily.Monospace)
}

@Composable
private fun CameraIcon() = Icon(painterResource(R.drawable.ic_camera), contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
