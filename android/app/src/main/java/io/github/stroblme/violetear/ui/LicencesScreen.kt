package io.github.stroblme.violetear.ui

import android.content.res.AssetManager
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.fromHtml
import androidx.compose.ui.unit.dp
import io.github.stroblme.violetear.R
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Something the APK carries, with its [credit] in markup and its [texts] by their numbers, as `build-aux/licences.py` writes it. */
private class Licence(val part: String, val name: String, val licence: String, val credit: String, val texts: List<String>)

private fun AssetManager.licence(name: String) = open("licences/$name").bufferedReader().use { it.readText() }

/** All the APK carries with the licence of each, whose text a tap opens. */
@Composable
fun LicencesScreen(onClose: () -> Unit) {
    val assets = LocalContext.current.assets
    val licences by produceState(emptyList<Licence>()) {
        value = withContext(Dispatchers.IO) {
            assets.licence("index").lines().map { line ->
                val (part, name, licence, credit, texts) = line.split('\t')
                Licence(part, name, licence, credit, texts.split(',').filter { it.isNotEmpty() })
            }
        }
    }
    var open by rememberSaveable { mutableStateOf<String?>(null) }
    val list = rememberLazyListState()
    Pages(licences.find { it.name == open }) { shown ->
        if (shown != null) return@Pages LicenceText(shown, onClose = { open = null })
        LicencePage("Licences", list, onClose) {
            for ((part, rows) in licences.groupBy { it.part }) {
                if (part.isNotEmpty()) item { Caption(part, Modifier.padding(start = Gutter, top = 16.dp, bottom = 8.dp)) }
                items(rows) {
                    ListItem(
                        headlineContent = { Text(it.name) },
                        supportingContent = { Text(it.licence) },
                        colors = flatRow(),
                        modifier = Modifier.clickable(role = Role.Button) { open = it.name },
                    )
                }
            }
        }
    }
}

@Composable
private fun LicenceText(licence: Licence, onClose: () -> Unit) {
    val assets = LocalContext.current.assets
    val texts by produceState(emptyList<List<String>>()) {
        // By paragraph, as the longest text is too much to lay out at once.
        value = withContext(Dispatchers.IO) { licence.texts.map { assets.licence(it).split("\n\n") } }
    }
    LicencePage(licence.name, rememberLazyListState(), onClose) {
        item {
            val links = TextLinkStyles(SpanStyle(color = MaterialTheme.colorScheme.primary))
            Text(AnnotatedString.fromHtml(licence.credit, links), Modifier.padding(horizontal = Gutter))
        }
        for (text in texts) {
            item { HorizontalDivider(Modifier.padding(Gutter)) }
            items(text) { Text(it, Modifier.padding(horizontal = Gutter, vertical = 4.dp), style = MaterialTheme.typography.bodyMedium) }
        }
    }
}

@Composable
private fun LicencePage(title: String, list: LazyListState, onClose: () -> Unit, content: LazyListScope.() -> Unit) {
    BackHandler(onBack = onClose)
    Surface {
        Column(Modifier.fillMaxSize().systemBarsPadding()) {
            ScreenBar(title) { Action(R.drawable.ic_close, "Close", onClick = onClose) }
            LazyColumn(Modifier.weight(1f), list, content = content)
        }
    }
}
