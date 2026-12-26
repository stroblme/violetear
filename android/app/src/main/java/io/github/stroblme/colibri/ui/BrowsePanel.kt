package io.github.stroblme.colibri.ui

import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.FilterChip
import androidx.compose.material3.ListItem
import androidx.compose.material3.SuggestionChip
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.LibraryModel
import io.github.stroblme.colibri.Narrowed
import io.github.stroblme.colibri.content.Content
import io.github.stroblme.colibri.content.Standing
import io.github.stroblme.colibri.ffi.contentOffer
import io.github.stroblme.colibri.photos
import java.time.Year

private enum class Page { Folders, Tags }

/** How many tags the search offers. */
private const val TAGS = 8

/**
 * The library's folders and tags over a search field, any of which narrows the grid. While the
 * field has the focus, searches to tap stand in place of the list.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun BrowsePanel(model: LibraryModel, now: Narrowed?, onClose: () -> Unit, onPick: (Narrowed) -> Unit) {
    var page by remember { mutableStateOf(Page.Folders) }
    var searching by remember { mutableStateOf(false) }
    // How high the list was, which the pills keep, so the panel stays where it is as the keyboard comes.
    var listed by remember { mutableIntStateOf(0) }
    // A search is there to be changed, where a folder or a tag was picked and not typed.
    val query = rememberTextFieldState(now?.takeIf { it.title == it.query }?.query.orEmpty())
    val folders by produceState<List<String>?>(null) { value = model.folders() }
    val tags by produceState<List<Pair<String, Int>>?>(null) { value = model.tags().map { it.name to it.count.toInt() } }
    Panel(onClose) { leave ->
        fun pick(narrowed: Narrowed) = leave { onPick(narrowed) }
        val focus = LocalFocusManager.current
        val typing = WindowInsets.isImeVisible
        // Back takes the keyboard alone, and the list comes back with it.
        LaunchedEffect(typing) { if (!typing) focus.clearFocus() }
        val typed = query.text.toString()
        val standing by Content.standing.collectAsState()
        val offer = remember(typed, standing) { if (standing == Standing.On) contentOffer(typed) else null }
        val low = low()
        // Its query is the title, as of one typed, so the words are there to be changed.
        val offered = @Composable { modifier: Modifier -> if (offer != null) Chip("Photos That Show “${offer.words}”", modifier, TextOverflow.Ellipsis) { pick(Narrowed(offer.query, offer.query)) } }
        Column(Modifier.imePadding()) {
            val room = Modifier.weight(1f, fill = false).fillMaxWidth().animateContentSize(moves(), Alignment.BottomStart)
            Box(room) {
                if (searching) {
                    val high = with(LocalDensity.current) { listed.toDp() }
                    Column(Modifier.heightIn(min = high)) {
                        if (!low) offered(Modifier.padding(horizontal = Gutter))
                        Pills(pills(Year.now().value, tags.orEmpty())) { pick(it.joined(typed)) }
                    }
                } else Column(Modifier.onSizeChanged { listed = it.height }) {
                    LazyColumn(Modifier.weight(1f, fill = false).fillMaxWidth()) {
                        when (page) {
                            Page.Folders -> {
                                items(folders.orEmpty(), key = { it }) { folder ->
                                    val name = folder.substringAfterLast('/')
                                    Entry(name, depth = folder.count { it == '/' }) { pick(Narrowed(name, "folder:\"$folder\"")) }
                                }
                                if (folders?.isEmpty() == true) item { Caption("No folders", Modifier.padding(Gutter)) }
                            }
                            Page.Tags -> {
                                items(tags.orEmpty(), key = { it.first }) { (tag, count) -> Entry(tag, photos(count)) { pick(tagged(tag)) } }
                                if (tags?.isEmpty() == true) item { Caption("No tags", Modifier.padding(Gutter)) }
                            }
                        }
                    }
                    Row(Modifier.padding(horizontal = Gutter), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for (choice in Page.entries) FilterChip(page == choice, onClick = { page = choice }, label = { Text(choice.name) })
                    }
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Field(query, "Search", Modifier.weight(1f).onFocusChanged {
                    searching = it.isFocused
                    // Seconds of a first search, which typing its words takes too.
                    if (it.isFocused) Content.loadText()
                }) { typed ->
                    typed.trim().let { if (it.isNotEmpty()) pick(Narrowed(it, it)) }
                }
                // The keyboard leaves it no room over the field there.
                if (low && searching) offered(Modifier.padding(end = Gutter).widthIn(max = 280.dp))
            }
        }
    }
}

/** [groups] of searches, which scroll where the keyboard leaves them little room. */
@Composable
private fun Pills(groups: List<List<Narrowed>>, onPick: (Narrowed) -> Unit) =
    Column(Modifier.verticalScroll(rememberScrollState()).padding(start = Gutter, end = Gutter, bottom = 8.dp)) {
        for (pills in groups) {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for (pill in pills) Chip(pill.title) { onPick(pill) }
            }
        }
    }

@Composable
private fun Chip(title: String, modifier: Modifier = Modifier, cut: TextOverflow = TextOverflow.MiddleEllipsis, onClick: () -> Unit) =
    SuggestionChip(onClick, label = { Text(title, maxLines = 1, overflow = cut) }, modifier)

/**
 * The searches to tap, alike ones together, in the core's query language, with the most used of
 * [tags]. RAW is none of them, as `kind:raw` lists the RAW of a pair without its JPEG, which a
 * rating or the trash would then miss.
 */
internal fun pills(year: Int, tags: List<Pair<String, Int>>): List<List<Narrowed>> = listOf(
    listOf(
        Narrowed("★ 5", "rating:5"),
        Narrowed("★ 4 and up", "rating:>=4"),
        Narrowed("★ 3 and up", "rating:>=3"),
        Narrowed("Unrated", "rating:0"),
    ),
    listOf(Narrowed("Picked", "flag:pick"), Narrowed("Rejected", "flag:reject")),
    listOf(Narrowed("Videos", "kind:video")),
    listOf(
        Narrowed("Last 7 days", "taken:last-7-days"),
        Narrowed("Last 30 days", "taken:last-30-days"),
        Narrowed("This year", "taken:$year"),
    ),
    tags.sortedByDescending { it.second }.take(TAGS).map { tagged(it.first) },
).filter { it.isNotEmpty() }

private fun tagged(tag: String) = Narrowed(tag, "tag:\"$tag\"")

/** This search together with what was [typed], the whole text being the title then, so it can be changed again. */
internal fun Narrowed.joined(typed: String): Narrowed =
    // In front, where a quote left open cannot swallow it.
    if (typed.isBlank()) this else "$query ${typed.trim()}".let { Narrowed(it, it) }

@Composable
private fun Entry(name: String, end: String? = null, depth: Int = 0, onClick: () -> Unit) = ListItem(
    headlineContent = { Text(name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) },
    trailingContent = end?.let { { Caption(it) } },
    colors = flatRow(),
    modifier = Modifier.clickable(onClick = onClick).padding(start = Gutter * depth),
)
