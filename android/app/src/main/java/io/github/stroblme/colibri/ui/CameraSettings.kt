package io.github.stroblme.colibri.ui

import android.Manifest.permission.ACCESS_BACKGROUND_LOCATION
import android.Manifest.permission.ACCESS_COARSE_LOCATION
import android.Manifest.permission.ACCESS_FINE_LOCATION
import android.Manifest.permission.BLUETOOTH_CONNECT
import android.Manifest.permission.POST_NOTIFICATIONS
import android.bluetooth.BluetoothAdapter
import android.content.ClipData
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.camera.Camera
import io.github.stroblme.colibri.camera.End
import io.github.stroblme.colibri.camera.Need
import io.github.stroblme.colibri.camera.Standing
import io.github.stroblme.colibri.camera.placesWork
import kotlinx.coroutines.launch

/** What the settings open for the camera. */
enum class CameraPage { None, Setup, Log }

/** Counts each return to the app and each time the quick settings close, after which a permission or Bluetooth may be another. */
@Composable
private fun returns(): Int {
    var count by remember { mutableIntStateOf(0) }
    LifecycleResumeEffect(Unit) {
        count++
        onPauseOrDispose {}
    }
    val focused = LocalWindowInfo.current.isWindowFocused
    LaunchedEffect(focused) { if (focused) count++ }
    return count
}

/** The switch for the place in photos, how it stands with the camera, and the way on where something is missing. */
@Composable
fun CameraPart(onOpen: (CameraPage) -> Unit) {
    Caption("Camera", Modifier.padding(start = Gutter, top = 16.dp, bottom = 8.dp))
    if (!placesWork) {
        ListItem(
            headlineContent = { Text("Add the place to photos") },
            supportingContent = { Text("Needs Android 16 or newer") },
            trailingContent = { Switch(checked = false, onCheckedChange = null, enabled = false) },
            colors = flatRow(),
        )
        return
    }
    val context = LocalContext.current
    val standing by Camera.standing.collectAsState()
    val lines by Camera.lines.collectAsState()
    val returns = returns()
    var ending by remember { mutableStateOf(false) }
    // Counted, since with no try running it is off before this is drawn anew.
    var ended by remember { mutableIntStateOf(0) }
    val on = remember(returns, ended) { Camera.association(context) != null }
    // Someone looking at how it stands waits for no pause.
    LaunchedEffect(returns) { if (on) Camera.again(context) }

    ListItem(
        headlineContent = { Text("Add the place to photos") },
        supportingContent = if (on) null else ({ Text("This phone sends its place to a Sony camera over Bluetooth") }),
        trailingContent = { Switch(checked = on && !ending, onCheckedChange = null, enabled = !ending) },
        colors = flatRow(),
        modifier = Modifier.toggleable(on && !ending, enabled = !ending, role = Role.Switch) {
            if (it) return@toggleable onOpen(CameraPage.Setup)
            ending = true
            Camera.off(context) {
                ending = false
                ended++
            }
        },
    )
    // Once it is off the row still leads to what happened until then.
    if (on || lines.isNotEmpty()) {
        ListItem(
            headlineContent = { Text(if (on) remember(returns, standing) { Camera.line(context, standing) } else "Off") },
            trailingContent = {
                Icon(painterResource(R.drawable.ic_info), contentDescription = "What happened", tint = MaterialTheme.colorScheme.primary)
            },
            colors = flatRow(),
            modifier = Modifier.clickable(role = Role.Button) { onOpen(CameraPage.Log) },
        )
    }
    if (!on || ending) return
    val need = remember(returns, standing) { Camera.missing(context) }
    val way = need?.let { STEPS.getValue(it).action } ?: "Pair again".takeIf { standing == Standing.Apart(End.Unpaired) }
    if (way != null) {
        FilledTonalButton(onClick = { onOpen(CameraPage.Setup) }, Modifier.padding(horizontal = Gutter, vertical = 8.dp)) { Text(way) }
    }
}

/** One thing to allow or to turn on, with the reason for it. */
private class Step(val title: String, val why: String, val action: String)

private val STEPS = mapOf(
    Need.Nearby to Step(
        "Nearby devices",
        "Colibri sends the place to the camera over Bluetooth, which Android calls access to nearby devices.",
        "Allow nearby devices",
    ),
    Need.Precise to Step(
        "Precise location",
        "The place in a photo is where this phone is, so Colibri needs its precise location.",
        "Allow location",
    ),
    Need.Always to Step(
        "Location all the time",
        "You switch the camera on while this phone is in your pocket and Colibri is closed, so please choose Allow all the time. " +
            "Colibri asks for the place only while the camera is linked and sends it to the camera alone.",
        "Allow all the time",
    ),
    Need.Bluetooth to Step("Bluetooth", "The camera is reached over Bluetooth, which is off.", "Turn Bluetooth on"),
    Need.Location to Step("Location", "This phone's location is off, and without it Android finds neither the camera nor the place.", "Turn location on"),
)

private val NOTE = Step(
    "Notification",
    "While the camera is linked a notification says how it stands, which Android shows only with your permission.",
    "Allow notifications",
)

/** What is still missing for the place to reach the camera, one step at a time, the pairing last. */
@Composable
fun CameraSetup(onClose: () -> Unit) {
    val context = LocalContext.current
    val returns = returns()
    // The one permission it works without.
    var quiet by rememberSaveable { mutableStateOf(false) }
    val need = remember(returns) { Camera.missing(context) }
    val asks = need == Need.Nearby || need == Need.Precise || need == Need.Always
    val note = remember(returns, quiet) { !quiet && context.checkSelfPermission(POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED }

    val activity = LocalActivity.current
    var asked by remember { mutableStateOf("") }
    val allow = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { answers ->
        // Android asks twice at most and then answers by itself, after which only its settings help.
        if (answers[asked] == false && activity?.shouldShowRequestPermissionRationale(asked) == false) {
            context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null)))
        }
    }
    val open = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) {}
    fun ask(vararg permissions: String) {
        asked = permissions.last()
        allow.launch(arrayOf(*permissions))
    }

    when {
        note && !asks -> StepPage(NOTE, onClose, onSkip = { quiet = true }) { ask(POST_NOTIFICATIONS) }
        need != null -> StepPage(STEPS.getValue(need), onClose) {
            when (need) {
                Need.Nearby -> ask(BLUETOOTH_CONNECT)
                Need.Precise -> ask(ACCESS_COARSE_LOCATION, ACCESS_FINE_LOCATION)
                Need.Always -> ask(ACCESS_BACKGROUND_LOCATION)
                Need.Bluetooth -> open.launch(Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE))
                Need.Location -> open.launch(Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS))
            }
        }
        else -> PairPage(onClose)
    }
}

/** A page of the way with its text at the top and what it asks for near the thumb. */
@Composable
private fun Page(title: String, onClose: () -> Unit, foot: @Composable () -> Unit, text: @Composable ColumnScope.() -> Unit) {
    BackHandler(onBack = onClose)
    Surface {
        Column(Modifier.fillMaxSize().systemBarsPadding()) {
            ScreenBar(title) { Action(R.drawable.ic_close, "Close", onClick = onClose) }
            Column(Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(horizontal = Gutter, vertical = 8.dp), content = text)
            Column(Modifier.fillMaxWidth().padding(Gutter)) { foot() }
        }
    }
}

@Composable
private fun StepPage(step: Step, onClose: () -> Unit, onSkip: (() -> Unit)? = null, onAct: () -> Unit) = Page(step.title, onClose, foot = {
    Row {
        Button(onAct, Modifier.weight(1f).height(48.dp)) { Text(step.action) }
        if (onSkip != null) TextButton(onSkip, Modifier.padding(start = 8.dp).height(48.dp)) { Text("Not now") }
    }
}) { Text(step.why, style = MaterialTheme.typography.bodyLarge) }

/** What to do in Creators' App and on the camera before the two are paired. */
@Composable
private fun PairPage(onClose: () -> Unit) {
    val context = LocalContext.current
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    val unpaired = remember { Camera.standing.value == Standing.Apart(End.Unpaired) }
    val lost = remember { unpaired && Camera.bonded(context) }
    // Nothing is left to do where the camera is there and paired, as after a permission given back.
    val done = remember { !unpaired && Camera.bonded(context) }
    LaunchedEffect(Unit) {
        if (done) {
            Camera.again(context)
            onClose()
        }
    }
    if (done) return
    // Its answer comes to `Camera.pair` by itself.
    val choose = rememberLauncherForActivityResult(ActivityResultContracts.StartIntentSenderForResult()) {}
    Page(if (lost) "Pair again" else "Pair the camera", onClose, foot = {
        problem?.let { Text(it, Modifier.padding(bottom = 16.dp), color = MaterialTheme.colorScheme.error) }
        Column(Modifier.fillMaxWidth().height(12.dp)) { if (busy) LinearProgressIndicator(Modifier.fillMaxWidth()) }
        Button(
            onClick = {
                busy = true
                problem = null
                Camera.pair(context, onAsk = { choose.launch(IntentSenderRequest.Builder(it).build()) }) {
                    busy = false
                    problem = it
                    if (it == null) onClose()
                }
            },
            enabled = !busy,
            modifier = Modifier.fillMaxWidth().height(48.dp),
        ) { Text(if (lost) "Pair again" else "Find the camera") }
    }) {
        val body = MaterialTheme.typography.bodyLarge
        if (lost) {
            Text("The camera or this phone no longer knows the other. Creators' App needs the camera added again after this too.", style = body)
        } else {
            Caption("In Creators' App")
            Text("If you use Sony's app, first turn its Location Information Linkage off, since the camera takes its place from one app only.", style = body)
        }
        Spacer(Modifier.height(24.dp))
        Caption("On the camera")
        Text("Open the menu Network, then Bluetooth, set Bluetooth Function to On and open Pairing. Confirm there as this phone asks to pair.", style = body)
        if (!lost) {
            Spacer(Modifier.height(8.dp))
            Text("A camera this phone is paired with already, as by Creators' App, only has to be on.", style = body)
        }
        Spacer(Modifier.height(24.dp))
        Caption("Cnct. while Power OFF")
        Text(
            "With this camera setting on, a camera that is off still answers this phone, so after a longer break the place may come a few minutes late. " +
                "It can stay on, as turning it off takes from Creators' App the photos of a camera that is off.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** What happened between the phone and the camera, for someone to look into. */
@Composable
fun CameraLog(onClose: () -> Unit) {
    val lines by Camera.lines.collectAsState()
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    val list = rememberLazyListState()
    // The newest stays in view.
    LaunchedEffect(lines.size) { if (lines.isNotEmpty()) list.scrollToItem(lines.lastIndex) }
    BackHandler(onBack = onClose)
    Surface {
        Column(Modifier.fillMaxSize().systemBarsPadding()) {
            ScreenBar("What happened") { Action(R.drawable.ic_close, "Close", onClick = onClose) }
            LazyColumn(Modifier.weight(1f).fillMaxWidth().padding(horizontal = Gutter), list) {
                items(lines) { Text(it.toString(), style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace) }
            }
            Button(
                onClick = { scope.launch { clipboard.setClipEntry(ClipEntry(ClipData.newPlainText("Colibri", lines.joinToString("\n")))) } },
                modifier = Modifier.fillMaxWidth().padding(Gutter).height(48.dp),
            ) { Text("Copy") }
        }
    }
}
