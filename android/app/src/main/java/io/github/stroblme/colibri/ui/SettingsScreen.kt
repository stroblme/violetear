package io.github.stroblme.colibri.ui

import android.app.UiModeManager
import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ListItem
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.R

/** What the app is set to, and which build of it this is. */
@Composable
fun SettingsScreen(onClose: () -> Unit) {
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences("settings", Context.MODE_PRIVATE) }
    var theme by remember { mutableStateOf(theme(prefs.getString(THEME, null))) }
    var page by rememberSaveable { mutableStateOf(CameraPage.None) }
    var licences by rememberSaveable { mutableStateOf(false) }
    if (licences) return LicencesScreen(onClose = { licences = false })
    when (page) {
        CameraPage.None -> {}
        CameraPage.Setup -> return CameraSetup(onClose = { page = CameraPage.None })
        CameraPage.Log -> return CameraLog(onClose = { page = CameraPage.None })
    }
    BackHandler(onBack = onClose)
    Surface {
        Column(Modifier.fillMaxSize().systemBarsPadding().verticalScroll(rememberScrollState())) {
            ScreenBar("Settings") { Action(R.drawable.ic_close, "Close settings", onClick = onClose) }
            Caption("Theme", Modifier.padding(start = Gutter, top = 16.dp, bottom = 8.dp))
            Column(Modifier.selectableGroup()) {
                for (choice in Theme.entries) {
                    ListItem(
                        headlineContent = { Text(choice.name) },
                        leadingContent = { RadioButton(choice == theme, onClick = null) },
                        colors = flatRow(),
                        modifier = Modifier.selectable(choice == theme, role = Role.RadioButton) {
                            theme = choice
                            prefs.edit().putString(THEME, choice.name).apply()
                            // Android keeps it for the app too and draws the next start in it.
                            context.getSystemService(UiModeManager::class.java).setApplicationNightMode(choice.mode)
                        },
                    )
                }
            }
            CameraPart(onOpen = { page = it })
            Spacer(Modifier.weight(1f))
            val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName }
            ListItem(
                headlineContent = { Text("Licences") },
                supportingContent = { Text("Colibri $version, GPL-3.0-or-later") },
                colors = flatRow(),
                modifier = Modifier.clickable(role = Role.Button) { licences = true },
            )
        }
    }
}

private const val THEME = "theme"

/** The page's colours, the system's unless the user chose one, by the mode Android knows it as. */
internal enum class Theme(val mode: Int) {
    System(UiModeManager.MODE_NIGHT_AUTO),
    Light(UiModeManager.MODE_NIGHT_NO),
    Dark(UiModeManager.MODE_NIGHT_YES),
}

/** The theme kept as [name], the system's where none is or no longer one. */
internal fun theme(name: String?): Theme = Theme.entries.find { it.name == name } ?: Theme.System
