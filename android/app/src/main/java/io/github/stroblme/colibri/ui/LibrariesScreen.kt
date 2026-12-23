package io.github.stroblme.colibri.ui

import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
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
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.stroblme.colibri.LibraryModel
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.hasAllFiles
import java.io.File

/**
 * Ask for access to all files where it is missing, then name a library's folder in the system
 * picker and open its real path, or open one of the libraries used before.
 */
@Composable
fun LibrariesScreen(model: LibraryModel) {
    val context = LocalContext.current
    var granted by remember { mutableStateOf(hasAllFiles()) }
    val libraries = remember { model.recents.list() }

    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        uri?.let { model.open(pathOf(it)) }
    }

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

            Button(onClick = { pick.launch(null) }, enabled = granted) { Text("Choose folder") }

            if (libraries.isNotEmpty()) {
                Spacer(Modifier.height(32.dp))
                Caption("Libraries")
                LazyColumn(Modifier.weight(1f, fill = false)) {
                    items(libraries, key = { it }) { root ->
                        ListItem(
                            headlineContent = { Text(File(root).name) },
                            supportingContent = {
                                Text(root, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                            },
                            leadingContent = {
                                Icon(
                                    painterResource(R.drawable.ic_folder),
                                    contentDescription = "Library",
                                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            },
                            colors = flatRow(),
                            modifier = Modifier.row { model.open(root) },
                        )
                    }
                }
            }
        }
    }
    // Answered in Settings, another activity, so this screen only learns of it on the way back.
    LifecycleResumeEffect(Unit) {
        granted = hasAllFiles()
        onPauseOrDispose {}
    }
}

/** The real path of a folder the picker named, on shared storage or a removable volume. */
private fun pathOf(uri: Uri): String = volumePath(
    DocumentsContract.getTreeDocumentId(uri),
    Environment.getExternalStorageDirectory().absolutePath,
)

/** The path a `volume:path` document id names, `primary` being shared storage at [primary]. */
internal fun volumePath(id: String, primary: String): String {
    val (volume, rest) = id.split(':', limit = 2).let { it[0] to it.getOrElse(1) { "" } }
    val root = if (volume == "primary") primary else "/storage/$volume"
    return if (rest.isEmpty()) root else "$root/$rest"
}
