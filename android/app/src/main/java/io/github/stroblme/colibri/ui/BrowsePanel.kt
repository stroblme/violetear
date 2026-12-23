package io.github.stroblme.colibri.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.ListItem
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.LibraryModel
import io.github.stroblme.colibri.Narrowed
import io.github.stroblme.colibri.photos

private enum class Page { Folders, Tags }

/** The library's folders and tags over a search field, any of which narrows the grid. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BrowsePanel(model: LibraryModel, now: Narrowed?, onClose: () -> Unit, onPick: (Narrowed) -> Unit) {
    var page by remember { mutableStateOf(Page.Folders) }
    // A search is there to be changed, where a folder or a tag was picked and not typed.
    val query = rememberTextFieldState(now?.takeIf { it.title == it.query }?.query.orEmpty())
    val folders by produceState<List<String>?>(null) { value = model.folders() }
    val tags by produceState<List<Pair<String, Int>>?>(null) { value = model.tags().map { it.name to it.count.toInt() } }
    ModalBottomSheet(onDismissRequest = onClose, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.imePadding()) {
            LazyColumn(Modifier.weight(1f, fill = false).fillMaxWidth()) {
                when (page) {
                    Page.Folders -> {
                        items(folders.orEmpty(), key = { it }) { folder ->
                            val name = folder.substringAfterLast('/')
                            Entry(name, depth = folder.count { it == '/' }) { onPick(Narrowed(name, "folder:\"$folder\"")) }
                        }
                        if (folders?.isEmpty() == true) item { Caption("No folders in this library", Modifier.padding(Gutter)) }
                    }
                    Page.Tags -> {
                        items(tags.orEmpty(), key = { it.first }) { (tag, count) ->
                            Entry(tag, photos(count)) { onPick(Narrowed(tag, "tag:\"$tag\"")) }
                        }
                        if (tags?.isEmpty() == true) item { Caption("No photo has a tag", Modifier.padding(Gutter)) }
                    }
                }
            }
            Row(Modifier.padding(horizontal = Gutter), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for (choice in Page.entries) FilterChip(page == choice, onClick = { page = choice }, label = { Text(choice.name) })
            }
            Field(query, "Search, as rating:>=4 or beach") { typed ->
                typed.trim().let { if (it.isNotEmpty()) onPick(Narrowed(it, it)) }
            }
        }
    }
}

@Composable
private fun Entry(name: String, end: String? = null, depth: Int = 0, onClick: () -> Unit) = ListItem(
    headlineContent = { Text(name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) },
    trailingContent = end?.let { { Caption(it) } },
    colors = flatRow(),
    modifier = Modifier.clickable(onClick = onClick).padding(start = Gutter * depth),
)
