package io.github.stroblme.colibri.ui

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
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.stroblme.colibri.LibraryModel
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.hasAllFiles
import java.io.File
import kotlinx.coroutines.Dispatchers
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

    // A folder that could not be opened comes back here, and this is where it says why.
    val snackbar = remember { SnackbarHostState() }
    val message = model.state.collectAsState().value.message
    message?.let {
        LaunchedEffect(it) {
            snackbar.showSnackbar(it)
            model.said(null)
        }
    }

    Scaffold(snackbarHost = { SnackbarHost(snackbar) }) { padding ->
        Column(
            Modifier.fillMaxSize().padding(padding).padding(horizontal = Gutter),
            verticalArrangement = Arrangement.Center,
        ) {
            Text("Colibri", style = MaterialTheme.typography.headlineSmall)
            Spacer(Modifier.height(8.dp))
            Text(
                "Choose your photos folder.",
                style = MaterialTheme.typography.bodyLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Spacer(Modifier.height(24.dp))

            if (!granted) {
                Text(
                    "Colibri needs access to all files to read your photos where they are. " +
                        "Colibri does not upload your photos.",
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

            Spacer(Modifier.height(32.dp))
            Libraries(model, Modifier.weight(1f, fill = false), onOpen = model::open)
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
 * unless a library is open, which stays so.
 */
@Composable
fun Libraries(model: LibraryModel, modifier: Modifier = Modifier, now: String? = null, onOpen: (String) -> Unit) {
    var libraries by remember { mutableStateOf(model.recents.list()) }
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
    // The panel over an open library has no gutter of its own.
    Caption("Libraries", Modifier.padding(start = if (now == null) 0.dp else Gutter))
    LazyColumn(modifier) {
        items(libraries, key = { it }) { root ->
            val missing = root in gone
            val dim = Modifier.alpha(if (missing) DIMMED else 1f)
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
                            IconButton(onClick = {
                                model.recents.drop(root)
                                libraries = model.recents.list()
                            }) { Icon(painterResource(R.drawable.ic_close), contentDescription = "Remove") }
                        }
                    }
                    root == now -> {
                        { Icon(painterResource(R.drawable.ic_check), contentDescription = "Open now", tint = MaterialTheme.colorScheme.primary) }
                    }
                    else -> null
                },
                colors = flatRow(),
                modifier = Modifier.clickable(enabled = now == null || !missing) { onOpen(root) },
            )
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
