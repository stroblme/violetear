package io.github.stroblme.colibri.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.LinearProgressIndicator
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
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.LibraryModel
import java.io.File
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

/** The library's photos as a plain list under their capture days, newest first, each by its name and folder. */
@Composable
fun LibraryScreen(model: LibraryModel) {
    val state by model.state.collectAsState()
    val name = File(state.root.orEmpty()).name
    val snackbar = remember { SnackbarHostState() }

    // Back closes the library for the Libraries screen, and Back there leaves the app.
    BackHandler { model.close() }

    state.message?.let { message ->
        LaunchedEffect(message) {
            snackbar.showSnackbar(message)
            model.said(null)
        }
    }

    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        contentWindowInsets = WindowInsets.safeDrawing,
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding)) {
            ScreenBar(name)
            // The room is kept when the bar goes, so the list does not move as a walk ends.
            Box(Modifier.fillMaxWidth().height(4.dp)) {
                if (state.opening || state.walking) LinearProgressIndicator(Modifier.fillMaxWidth())
            }
            if (state.days.isEmpty()) {
                Box(Modifier.fillMaxSize().padding(Gutter), contentAlignment = Alignment.Center) {
                    // A failure says why where the rows would be, never that there are none.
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
            } else {
                LazyColumn(Modifier.fillMaxSize()) {
                    for (day in state.days) {
                        item(key = "day ${day.day}") {
                            Caption(title(day.day), Modifier.padding(start = Gutter, end = Gutter, top = 24.dp, bottom = 8.dp))
                        }
                        items(day.photos, key = { it }) { rel ->
                            ListItem(
                                headlineContent = {
                                    Text(rel.substringAfterLast('/'), maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                                },
                                // A photo at the root is in the library itself, so its name stands for the folder.
                                supportingContent = {
                                    Text(
                                        rel.substringBeforeLast('/', name),
                                        maxLines = 1,
                                        overflow = TextOverflow.MiddleEllipsis,
                                    )
                                },
                                colors = flatRow(),
                            )
                        }
                    }
                }
            }
        }
    }
}

/** A capture day as the phone's locale writes a date, or what stands for none. */
private fun title(day: String?): String =
    day?.let { LocalDate.parse(it).format(DateTimeFormatter.ofLocalizedDate(FormatStyle.FULL)) } ?: "No capture date"
