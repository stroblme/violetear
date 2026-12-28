package io.github.stroblme.violetear.ui

import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Button
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.SwipeToDismissBox
import androidx.compose.material3.SwipeToDismissBoxDefaults
import androidx.compose.material3.SwipeToDismissBoxState
import androidx.compose.material3.SwipeToDismissBoxValue
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.stroblme.violetear.LibraryModel
import io.github.stroblme.violetear.R
import io.github.stroblme.violetear.hasAllFiles
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Ask for access to all files where it is missing, then name a library's folder in the system
 * picker and open its real path, or open one of the libraries used before.
 */
@Composable
fun LibrariesScreen(model: LibraryModel) {
    val context = LocalContext.current
    var granted by remember { mutableStateOf(hasAllFiles()) }
    val pick = folderPicker(model)

    // A folder that could not be opened comes back here, and this is where it says why,
    // at once and not after an Undo on offer.
    val snackbar = remember { SnackbarHostState() }
    val message = model.state.collectAsState().value.message
    message?.let {
        LaunchedEffect(it) {
            snackbar.currentSnackbarData?.dismiss()
            snackbar.showSnackbar(it)
            model.said(null)
        }
    }
    val scope = rememberCoroutineScope()

    Scaffold(snackbarHost = { SnackbarHost(snackbar) }) { padding ->
        Column(
            Modifier.fillMaxSize().padding(padding).padding(horizontal = Gutter),
            verticalArrangement = Arrangement.Center,
        ) {
            Text("Violetear", style = MaterialTheme.typography.headlineSmall)
            Spacer(Modifier.height(24.dp))

            if (!granted) {
                Text(
                    "Violetear needs access to all files to read your photos.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(16.dp))
                FilledTonalButton(onClick = {
                    context.startActivity(
                        Intent(
                            Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                            Uri.fromParts("package", context.packageName, null),
                        ),
                    )
                }) { Text("Allow access") }
                Spacer(Modifier.height(24.dp))
            }

            Button(onClick = pick, enabled = granted) { Text("Choose folder") }

            Spacer(Modifier.height(16.dp))
            Libraries(
                model,
                Modifier.weight(1f, fill = false),
                onRemoved = { root, back ->
                    scope.launch {
                        snackbar.currentSnackbarData?.dismiss()
                        val answer = snackbar.showSnackbar("Removed ${File(root).name} from the list", "Undo", duration = SnackbarDuration.Long)
                        if (answer == SnackbarResult.ActionPerformed) back()
                    }
                },
                onOpen = model::open,
            )
        }
    }
    // Answered in Settings, another activity, so this screen only learns of it on the way back.
    LifecycleResumeEffect(Unit) {
        granted = hasAllFiles()
        onPauseOrDispose {}
    }
}

/** Ask the system for a folder and [onOpen] it as a library, [onPicked] once one was picked. */
@Composable
fun folderPicker(model: LibraryModel, onPicked: () -> Unit = {}, onOpen: (String) -> Unit = model::open): () -> Unit {
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        onPicked()
        pathOf(uri)?.let(onOpen) ?: model.said("Cannot open this folder: pick it from this phone's own storage")
    }
    return { pick.launch(null) }
}

/**
 * The libraries used before, last used first, the one at [now] marked as open. One whose folder is
 * gone shows dimmed until it is removed, as on the desktop. A tap on it says why it does not open,
 * unless a library is open, which stays so. While none is, a swipe sideways takes any off the list,
 * and [onRemoved] gets what puts it back.
 */
@Composable
fun Libraries(
    model: LibraryModel,
    modifier: Modifier = Modifier,
    now: String? = null,
    onRemoved: (root: String, back: () -> Unit) -> Unit = { _, _ -> },
    onOpen: (String) -> Unit,
) {
    var libraries by remember { mutableStateOf(model.recents.list()) }
    fun remove(root: String) {
        val at = libraries.indexOf(root)
        if (at < 0) return
        model.recents.drop(root)
        libraries = model.recents.list()
        onRemoved(root) {
            model.recents.putBack(root, at)
            libraries = model.recents.list()
        }
    }
    // Each return looks again, as another app may have moved a folder meanwhile.
    var returns by remember { mutableStateOf(0) }
    LifecycleResumeEffect(Unit) {
        returns++
        onPauseOrDispose {}
    }
    // Those whose folder is gone, looked for off the main thread, and only where access lets the
    // app see a folder at all.
    val gone by produceState(emptySet<String>(), libraries, returns) {
        value = withContext(Dispatchers.IO) {
            if (hasAllFiles()) libraries.filterNot { File(it).isDirectory }.toSet() else emptySet()
        }
    }
    if (libraries.isEmpty()) return
    LazyColumn(modifier) {
        items(libraries, key = { it }) { root ->
            val missing = root in gone
            val dim = Modifier.alpha(if (missing) DIMMED else 1f)
            // Not saved, or Undo would bring a row back as it was swiped away.
            val threshold = SwipeToDismissBoxDefaults.positionalThreshold
            val swipe = remember { SwipeToDismissBoxState(SwipeToDismissBoxValue.Settled, threshold) }
            SwipeToDismissBox(
                swipe,
                backgroundContent = {},
                Modifier.animateItem(fadeInSpec = null, moves(), moves()),
                gesturesEnabled = now == null,
                onDismiss = { remove(root) },
            ) {
                ListItem(
                    headlineContent = { Text(File(root).name, dim) },
                    supportingContent = { Text(root, dim, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) },
                    leadingContent = {
                        Icon(
                            painterResource(R.drawable.ic_folder),
                            contentDescription = "Library",
                            modifier = dim,
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    },
                    trailingContent = when {
                        missing -> {
                            {
                                IconButton(onClick = { remove(root) }) { Icon(painterResource(R.drawable.ic_close), contentDescription = "Remove") }
                            }
                        }
                        root == now -> {
                            { Icon(painterResource(R.drawable.ic_check), contentDescription = "Open now", tint = MaterialTheme.colorScheme.primary) }
                        }
                        else -> null
                    },
                    colors = flatRow(),
                    modifier = Modifier.clickable(enabled = now == null || !missing) { onOpen(root) }.semantics {
                        if (now == null) customActions = listOf(CustomAccessibilityAction("Remove from the list") { remove(root); true })
                    },
                )
            }
        }
    }
}

/** Material's opacity for content that is there but cannot be used. */
private const val DIMMED = 0.38f

/** The real path of a folder the picker named ([treePath]). */
private fun pathOf(uri: Uri): String? = treePath(
    uri.authority,
    DocumentsContract.getTreeDocumentId(uri),
    Environment.getExternalStorageDirectory().absolutePath,
)

/**
 * The path the tree [id] of the provider at [authority] names, on shared storage or a removable
 * volume, or a `raw:` one of Downloads, as accent reads them, and `null` for any other, whose id
 * names no path.
 */
internal fun treePath(authority: String?, id: String, primary: String): String? = when (authority) {
    "com.android.externalstorage.documents" -> volumePath(id, primary)
    "com.android.providers.downloads.documents" -> id.removePrefix("raw:").takeIf { it != id }
    else -> null
}

/** The path a `volume:path` document id names, `primary` being shared storage at [primary]. */
internal fun volumePath(id: String, primary: String): String {
    val (volume, rest) = id.split(':', limit = 2).let { it[0] to it.getOrElse(1) { "" } }
    val root = if (volume == "primary") primary else "/storage/$volume"
    return if (rest.isEmpty()) root else "$root/$rest"
}
