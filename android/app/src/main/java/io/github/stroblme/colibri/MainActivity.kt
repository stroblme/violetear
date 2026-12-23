package io.github.stroblme.colibri

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import io.github.stroblme.colibri.ui.ColibriTheme
import io.github.stroblme.colibri.ui.LibrariesScreen
import io.github.stroblme.colibri.ui.LibraryScreen

/** The Libraries screen, or the library open. */
class MainActivity : ComponentActivity() {
    private val model: LibraryModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Native.setUp()
        enableEdgeToEdge()
        // Before anything is drawn, so the Libraries screen does not flash up on the way to the library.
        model.start()
        setContent {
            ColibriTheme {
                val state by model.state.collectAsState()
                if (state.root == null) LibrariesScreen(model) else LibraryScreen(model)
            }
        }
    }

    override fun onResume() {
        super.onResume()
        // Nothing reaches an unwatched library by itself, so this is where it catches up with
        // whatever another app did while this one was in the background.
        model.rescan()
    }
}
