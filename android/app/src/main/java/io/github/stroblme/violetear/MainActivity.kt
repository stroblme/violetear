package io.github.stroblme.violetear

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import io.github.stroblme.violetear.content.Content
import io.github.stroblme.violetear.ui.VioletearTheme
import io.github.stroblme.violetear.ui.LibrariesScreen
import io.github.stroblme.violetear.ui.LibraryScreen
import io.github.stroblme.violetear.ui.Pages
import io.github.stroblme.violetear.ui.SettingsScreen
import kotlinx.coroutines.launch

/** The Libraries screen, or the library open, or the settings over either. */
class MainActivity : ComponentActivity() {
    private val model: LibraryModel by viewModels()

    /** The settings were asked for from outside, as by the camera's notification. */
    private var asked by mutableStateOf(false)

    /** So was the camera, by the notification of its session. */
    private var askedCamera by mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Native.setUp()
        Content.load(this)
        enableEdgeToEdge()
        // Before anything is drawn, so the Libraries screen does not flash up on the way to the library.
        model.start()
        if (savedInstanceState == null) ask(intent)
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                launch { model.followIndex() }
                Content.follow()
            }
        }
        setContent {
            VioletearTheme {
                val state by model.state.collectAsState()
                var settings by rememberSaveable { mutableStateOf(false) }
                LaunchedEffect(asked) {
                    if (asked) settings = true
                    asked = false
                }
                var camera by rememberSaveable(state.root) { mutableStateOf(false) }
                LaunchedEffect(askedCamera, state.root) {
                    if (state.root != null && askedCamera) {
                        camera = true
                        askedCamera = false
                    }
                }
                // The settings over a library are its own page.
                Pages(if (state.root != null) null else settings) { on ->
                    when (on) {
                        null -> LibraryScreen(model, settings, onSettings = { settings = it }, camera, onCamera = { camera = it })
                        true -> SettingsScreen(model, onClose = { settings = false })
                        false -> LibrariesScreen(model)
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        ask(intent)
    }

    private fun ask(intent: Intent) {
        asked = intent.getBooleanExtra(SETTINGS, false)
        askedCamera = intent.getBooleanExtra(CAMERA, false)
    }

    override fun onResume() {
        super.onResume()
        // Nothing reaches an unwatched library by itself, so this is where it catches up with
        // whatever another app did while this one was in the background.
        model.rescan()
    }

    override fun onStop() {
        super.onStop()
        Content.unloadText()
    }

    companion object {
        /** The extra that opens the settings. */
        const val SETTINGS = "settings"

        /** The extra that opens the Camera screen over the library. */
        const val CAMERA = "camera"
    }
}
