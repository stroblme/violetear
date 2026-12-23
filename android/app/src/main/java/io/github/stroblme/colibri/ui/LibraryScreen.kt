package io.github.stroblme.colibri.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.material3.LinearProgressIndicator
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.LibraryModel
import io.github.stroblme.colibri.LibraryState
import java.io.File

/** The library's photos as a grid under their capture days or one of them full screen. */
@Composable
fun LibraryScreen(model: LibraryModel) {
    val state by model.state.collectAsState()
    val snackbar = remember { SnackbarHostState() }
    val grid = remember(state.root) { LazyGridState() }
    var open by remember(state.root) { mutableStateOf<String?>(null) }

    // Back closes the library for the Libraries screen, where Back leaves the app.
    BackHandler { model.close() }

    state.message?.let { message ->
        LaunchedEffect(message) {
            snackbar.showSnackbar(message)
            model.said(null)
        }
    }

    Scaffold(
        snackbarHost = { SnackbarHost(snackbar, Modifier.navigationBarsPadding().padding(bottom = BarRoom)) },
        contentWindowInsets = WindowInsets(0),
    ) { padding ->
        Box(Modifier.fillMaxSize().padding(padding)) {
            val shown = open
            if (shown != null && state.photos.isNotEmpty()) {
                PhotoScreen(model, state, shown, onClose = { rel ->
                    open = null
                    grid.show(state, rel)
                })
                return@Box
            }
            Column(Modifier.fillMaxSize().statusBarsPadding()) {
                ScreenBar(File(state.root.orEmpty()).name)
                // The room is kept when the bar goes, so the grid does not move as a walk ends.
                Box(Modifier.fillMaxWidth().height(4.dp)) {
                    if (state.opening || state.walking) LinearProgressIndicator(Modifier.fillMaxWidth())
                }
                if (state.photos.isEmpty()) {
                    Nothing(state)
                } else {
                    Grid(
                        state = state,
                        grid = grid,
                        pictures = model.pictures,
                        onOpen = { open = it },
                    )
                }
            }
        }
    }
}

/** The room the bars take at most at the foot of the screen, over the system's own. */
val BarRoom = 112.dp

/** What stands where no photo is, a failure's reason and never that there are none. */
@Composable
private fun Nothing(state: LibraryState) = Box(Modifier.fillMaxSize().padding(Gutter), contentAlignment = Alignment.Center) {
    Text(
        state.problem ?: when {
            state.opening -> "Opening library…"
            state.walking -> "Looking for photos…"
            else -> "No photos in this folder"
        },
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}
