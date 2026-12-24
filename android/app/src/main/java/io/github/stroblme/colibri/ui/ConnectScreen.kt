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
import io.github.stroblme.colibri.ffi.trustCamera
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

/** The way to the camera remembered, or to one that is not known yet. */
@Composable
fun ConnectScreen(state: RemoteState, root: String, snackbar: SnackbarHostState, onClose: () -> Unit) {
    val context = LocalContext.current
    var step by remember { mutableStateOf<Stage>(Stage.Find) }
    val address = rememberTextFieldState()
    fun back() {
        step = Stage.Find
        Remote.end()
        Remote.seen()
    }
    when (val now = step) {
        Stage.Find -> FindPage(state, address, snackbar, onStep = { step = it }, onConnect = { Remote.connect(context, root, it) }, onClose)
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
    address: TextFieldState,
    snackbar: SnackbarHostState,
    onStep: (Stage) -> Unit,
    onConnect: (Login) -> Unit,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val camera = state.camera
    /** What stood in the way as a camera was looked for last. */
    var obstacle by remember { mutableStateOf<Obstacle?>(null) }
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    /** Where the camera remembered is, `null` while it is looked for. */
    var place by remember(camera?.name) { mutableStateOf<Place?>(null) }
    var looks by remember { mutableIntStateOf(0) }
    /** A tap on Connect waits for [place]. */
    var wanted by remember { mutableStateOf(false) }
    var hosts by remember { mutableStateOf(emptyList<String>()) }

    suspend fun enter(camera: Kept, address: String) =
        Remote.login(camera, address)?.let(onConnect) ?: onStep(Stage.LogIn(camera.name, address, Remote.known()))

    /** Read the key at [address], which nobody is logged in for. */
    fun check(address: String) = scope.launch {
        busy = true
        problem = null
        withContext(Dispatchers.IO) { runCatching { cameraKey(Remote.known(), camera?.name ?: address, address) } }
            .onSuccess {
                when (val trust = it.trust) {
                    is Trust.Changed -> onStep(Stage.Changed(address, it, trust.v1))
                    Trust.Known -> if (camera != null) {
                        place = Place.At(address)
                        enter(camera, address)
                    }
                    Trust.New -> onStep(Stage.Compare(address, it))
                }
            }
            .onFailure { if (obstacle() == Obstacle.Barred) obstacle = Obstacle.Barred else problem = failure("Cannot reach the camera at $address", it) }
        busy = false
    }

    fun look() = scope.launch {
        busy = true
        problem = null
        obstacle = obstacle()
        hosts = if (obstacle == null) search() else emptyList()
        if (obstacle == null && hosts.isEmpty()) problem = "No camera answered on this network. Type the address it shows if it is there."
        busy = false
    }

    // The camera may have another address by now, so it is looked for before anyone taps.
    LaunchedEffect(camera?.name, looks) {
        if (camera == null) return@LaunchedEffect
        obstacle = obstacle()
        place = if (obstacle == null) Remote.find(camera) else Place.Nowhere
    }
    // What stood in the way may have been put right in the phone's settings.
    LifecycleResumeEffect(camera?.name) {
        if (obstacle != null) {
            obstacle = null
            place = null
            looks++
        }
        onPauseOrDispose {}
    }
    LaunchedEffect(place, wanted) {
        if (!wanted || camera == null) return@LaunchedEffect
        val at = place ?: return@LaunchedEffect
        wanted = false
        when (at) {
            // Not in here, as this ends with the next change of what it waits for.
            is Place.At -> scope.launch { enter(camera, at.address) }
            is Place.Changed -> onStep(Stage.Changed(at.address, at.key, at.before))
            Place.Nowhere -> {}
        }
    }

    val lost = place == Place.Nowhere
    val linking = state.link != Link.Down || wanted
    FormPage("Camera", snackbar, onClose, foot = {
        val typed = address.text.trim().toString()
        Problem(problem ?: state.why?.let { if (state.dropped) "The camera went away. $it" else it })
        Busy(busy || linking || (camera != null && place == null))
        if (camera == null || lost) {
            OutlinedTextField(
                address,
                Modifier.fillMaxWidth().padding(bottom = 16.dp),
                enabled = !busy && !linking,
                label = { Text("Address the camera shows") },
                lineLimits = TextFieldLineLimits.SingleLine,
                keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Go),
                onKeyboardAction = { if (typed.isNotEmpty()) check(typed) },
            )
        }
        val label = when {
            obstacle == Obstacle.Barred -> "Open the phone's settings"
            camera == null && typed.isEmpty() -> "Find the camera"
            state.dropped && state.why != null -> "Reconnect"
            else -> "Connect"
        }
        Go(label, enabled = !busy && !linking) {
            when {
                obstacle == Obstacle.Barred -> context.openAppPage()
                typed.isNotEmpty() && (camera == null || lost) -> check(typed)
                camera == null -> look()
                else -> {
                    wanted = true
                    if (lost) {
                        place = null
                        looks++
                    }
                }
            }
        }
        // The camera may show another password by now, as after it was reset.
        if (camera != null && state.why != null && !state.dropped) {
            TextButton(
                { onStep(Stage.LogIn(camera.name, (place as? Place.At)?.address ?: camera.address, Remote.known())) },
                Modifier.fillMaxWidth().height(48.dp),
                enabled = !linking,
            ) { Text("Type the password again") }
        }
    }) {
        Waiting(state)
        val stands = when (obstacle) {
            Obstacle.Barred -> BARRED
            Obstacle.Offline -> OFFLINE
            null -> null
        }
        if (camera == null) {
            Caption("On the camera", Modifier.padding(horizontal = Gutter))
            Said(
                "Turn on PC Remote in the Network menu with Access Authen. on, and take out the USB cable, as the camera answers over Wi-Fi only then. " +
                    "It has to be on the same Wi-Fi as this phone or on this phone's hotspot.",
            )
            if (stands != null) Said(stands, Modifier.padding(top = 24.dp))
            if (hosts.isNotEmpty()) {
                Caption("Found on this network", Modifier.padding(start = Gutter, end = Gutter, top = 24.dp))
                for (host in hosts) {
                    ListItem(
                        headlineContent = { Text(host) },
                        leadingContent = { CameraIcon() },
                        colors = flatRow(),
                        modifier = Modifier.clickable(enabled = !busy, role = Role.Button) { check(host) },
                    )
                }
            }
        } else {
            ListItem(
                headlineContent = { Text(camera.model) },
                supportingContent = {
                    Text(
                        when (val at = place) {
                            null -> "Looking for it…"
                            is Place.At -> "At ${at.address}"
                            is Place.Changed -> "It shows another key"
                            Place.Nowhere -> "Not found"
                        },
                    )
                },
                leadingContent = { CameraIcon() },
                trailingContent = { Action(R.drawable.ic_delete, "Forget the camera", enabled = !linking) { Remote.forget() } },
                colors = flatRow(),
            )
            if (lost) Said(stands ?: "It answers neither where it was last nor elsewhere on this network. Turn it on with PC Remote, or type the address it shows.", Modifier.padding(top = 8.dp))
        }
    }
}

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
