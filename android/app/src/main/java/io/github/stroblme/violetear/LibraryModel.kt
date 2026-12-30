package io.github.stroblme.violetear

import android.app.Application
import android.content.Context
import android.os.Environment
import android.util.Log
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.stroblme.violetear.content.Content
import io.github.stroblme.violetear.ffi.CameraSession
import io.github.stroblme.violetear.ffi.CardShot
import io.github.stroblme.violetear.ffi.VioletearException
import io.github.stroblme.violetear.ffi.ContentCount
import io.github.stroblme.violetear.ffi.ContentModel
import io.github.stroblme.violetear.ffi.Details
import io.github.stroblme.violetear.ffi.Event
import io.github.stroblme.violetear.ffi.Flag
import io.github.stroblme.violetear.ffi.PhotoEditor
import io.github.stroblme.violetear.ffi.PhotoLibrary
import io.github.stroblme.violetear.ffi.PhotoRow
import io.github.stroblme.violetear.ffi.Tag
import io.github.stroblme.violetear.ffi.ranks
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/**
 * The library open and its listing. Every core call blocks, so each runs on [Dispatchers.IO], and
 * the library is walked again on each return to the app ([rescan]) since nothing watches it.
 */
class LibraryModel(app: Application) : AndroidViewModel(app) {
    private val _state = MutableStateFlow(LibraryState())
    val state: StateFlow<LibraryState> = _state.asStateFlow()

    val recents = Recents(app)
    val pictures = Pictures(File(app.cacheDir, "thumbnails"), File(app.cacheDir, "tiles"))
    private val trash = Trash(app)
    private val copies = Copies(app)

    private val cache = indexFolder(app)

    private val _editing = MutableStateFlow<Editing?>(null)

    /** The photo in the editor. */
    val editing: StateFlow<Editing?> = _editing.asStateFlow()

    /** Set and cleared on the main thread, which is where whatever was read for it is published. */
    @Volatile private var library: PhotoLibrary? = null

    /** [start] has run in this process, so a library closed since stays closed. */
    private var started = false

    /**
     * A return came while a walk ran, which may have listed the folder a new photo landed in
     * already, so another walk follows it. Read and written on the main thread.
     */
    private var again = false

    /** What Browse asks for, which the state says once its photos are listed. Main thread. */
    private var asked: Narrowed? = null

    /**
     * What the user changed and the core has not written yet, laid over each listing meanwhile, so
     * one read before the write puts nothing back. A photo's change to `null` takes it off the
     * list. Main thread.
     */
    private val pending = mutableListOf<Edit>()

    private class Edit(val rels: Set<String>, val trashed: Boolean = false, val change: (PhotoRow) -> PhotoRow?)

    /**
     * Held by each listing and each write, one at a time in the order asked, so a listing shows a
     * write whole or, under [pending], not at all.
     */
    private val work = Mutex()

    /** Outlives the screen, as a write asked for lands whatever closes meanwhile. */
    private val writes = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    init {
        // The switch goes on and off beside an open library too.
        viewModelScope.launch { Content.model.collect { model -> library?.let { equip(it, model) } } }
    }

    /**
     * Open the library used last in place of the Libraries screen, once a process, unless access
     * to all files is missing, which only that screen asks for.
     */
    fun start() {
        if (started) return
        started = true
        if (_state.value.root != null || !hasAllFiles()) return
        recents.list().firstOrNull()?.let { open(it) }
    }

    /** Open [root], leaving the Libraries screen at once, and drop the answer if another was asked for meanwhile. */
    fun open(root: String) {
        // Without access a walk finds the folder empty, which would say something false about it.
        if (!hasAllFiles()) return said("Cannot open this folder: access to all files is not allowed")
        // The library open until now goes at once, a dead one too, so no return walks it meanwhile.
        release(library)
        library = null
        forget()
        _state.value = LibraryState(root = root, opening = true)
        viewModelScope.launch {
            val opened = withContext(Dispatchers.IO) { runCatching { PhotoLibrary.open(root, cache) } }
            val now = _state.value
            if (now.root != root || !now.opening) {
                opened.onSuccess { release(it) }
                return@launch
            }
            opened
                .onSuccess {
                    library = it
                    recents.touch(root)
                    _state.value = LibraryState(root = root, walking = true)
                    listen(it)
                }
                .onFailure {
                    // Back to the Libraries screen, which says why.
                    _state.value = LibraryState()
                    fail("Cannot open this folder", it)
                }
        }
    }

    /** List [l] and then drain its events for as long as it is the library open. */
    private fun listen(l: PhotoLibrary) = viewModelScope.launch(Dispatchers.IO) {
        relist(l)
        equip(l, Content.model.value)
        try {
            while (isActive && library === l) {
                // Half a second is short enough that closing is not felt and long enough that a
                // quiet app does not wake up for nothing.
                val batch = runCatching { l.nextEvents(500u) }.getOrElse {
                    if (library === l) fail("Cannot follow the library", it)
                    return@launch
                }
                if (batch.isNotEmpty()) apply(l, batch)
            }
        } finally {
            // However the loop ends, nothing will say a walk is over any more.
            withContext(NonCancellable) { publishFor(l) { it.copy(walking = false) } }
        }
    }

    /** Take in [batch], read for [l], and list the library again where it changed. */
    private suspend fun apply(l: PhotoLibrary, batch: List<Event>) {
        var changed = false
        var ended: String? = null
        for (event in batch) when (event) {
            Event.Walked -> {
                changed = true
                walked(l)
            }
            Event.Changed -> changed = true
            is Event.Unnamed -> publishFor(l) { it.copy(message = "Left out ${photos(event.count.toInt())} without a UTF-8 name") }
            is Event.WorkerGone -> {
                changed = true
                ended = event.why.replaceFirstChar(Char::uppercase)
                Log.w(Native.TAG, event.why)
            }
        }
        if (changed) relist(l)
        // The batches the walk wrote before the worker ended are listed by now, so the reason
        // stands where no photo is, or else in the `Snackbar`.
        ended?.let { why ->
            publishFor(l) {
                it.copy(walking = false, gone = true, problem = why, message = if (it.photos.isEmpty()) it.message else why)
            }
        }
    }

    /** Read the photos of [l] again, keeping what was listed where they cannot be read, as a refresh nobody asked for does. */
    private suspend fun relist(l: PhotoLibrary) = work.withLock {
        // ponytail: the whole library crosses the FFI at each batch of a walk. Page it, or list
        // only the days on screen, once a library is far larger than 5,000 photos.
        val narrowed = withContext(Dispatchers.Main.immediate) { asked }
        val rows = runCatching { withContext(Dispatchers.IO) { l.photos(narrowed?.query.orEmpty()) } }.getOrElse {
            val off = it is VioletearException.ContentOff
            val why = if (off) null else logged("Cannot list the photos", it)
            publishFor(l) { s ->
                when {
                    // What was listed before is not what was asked for.
                    off && asked == narrowed -> s.copy(narrowed = narrowed, searching = false, off = true, photos = emptyList(), cells = emptyList(), problem = null)
                    s.photos.isEmpty() -> s.copy(searching = false, problem = why)
                    else -> s
                }
            }
            return@withLock
        }
        val closest = narrowed?.byContent() == true
        val cells = withContext(Dispatchers.Default) { cells(rows, closest) }
        val left = if (closest && rows.isEmpty()) indexed()?.waiting?.toInt() ?: 0 else 0
        publishFor(l) {
            // Another choice was made meanwhile, whose own listing waits for this one.
            if (asked != narrowed) return@publishFor it
            val problem = if (it.gone) it.problem else if (left > 0) "No results yet, ${photos(left)} not indexed" else null
            edited(it.copy(narrowed = narrowed, searching = false, off = false, photos = rows, cells = cells, problem = problem))
        }
    }

    /** [state] with every [pending] change laid over its photos. */
    private fun edited(state: LibraryState): LibraryState {
        if (pending.isEmpty()) return state
        val photos = state.photos.mapNotNull { photo ->
            pending.fold<Edit, PhotoRow?>(photo) { p, edit -> if (p != null && p.rel in edit.rels) edit.change(p) else p }
        }
        return state.copy(photos = photos, cells = if (photos.size == state.photos.size) state.cells else cells(photos, state.cells.closest))
    }

    /** A walk of [l] ended, so the bar goes, unless a return asked for another meanwhile. */
    private suspend fun walked(l: PhotoLibrary) = withContext(Dispatchers.Main.immediate) {
        if (library !== l) return@withContext
        if (again) {
            again = false
            ask(l)
        } else {
            // The walk left out what the trash took, so its listing needs no change laid over it.
            pending.removeAll { it.trashed }
            _state.update { it.copy(walking = false) }
        }
    }

    /**
     * Walk the library again, which is what the app does in place of watching it, once a walk
     * running ends, so returns during one ask for one more walk and not for one each. A library
     * whose worker ended is opened again instead.
     */
    fun rescan() {
        val l = library ?: return
        val now = _state.value
        viewModelScope.launch(Dispatchers.IO) {
            trash.sweep()
            copies.clear()
        }
        if (now.gone) return open(now.root ?: return)
        if (now.walking) {
            again = true
            return
        }
        _state.update { it.copy(walking = true) }
        ask(l)
    }

    /** Ask the core to walk [l] again, which ends in [Event.Walked]. */
    private fun ask(l: PhotoLibrary) = viewModelScope.launch(Dispatchers.IO) {
        runCatching { l.rescan() }.onFailure {
            publishFor(l) { s -> s.copy(walking = false) }
            if (library === l) fail("Cannot refresh the library", it)
        }
    }

    /** Show the photos [to] finds alone, or the whole library for `null`. */
    fun narrow(to: Narrowed?) {
        val l = library ?: return
        asked = to
        // Its words may take seconds, where any other search is listed at once.
        if (to?.byContent() == true) {
            _state.update { it.copy(narrowed = to, searching = true, off = false, photos = emptyList(), cells = emptyList(), problem = null) }
        }
        viewModelScope.launch {
            // The seconds its model may take to load are waited for here, so another choice is listed meanwhile.
            if (to?.byContent() == true) Content.loadText().join()
            relist(l)
        }
    }

    /** Have [l] search by content with [model], or with `null` no more, and look again where such a search is what shows. */
    private suspend fun equip(l: PhotoLibrary, model: ContentModel?) {
        withContext(Dispatchers.IO) { runCatching { l.setContent(model) } }
            // Neither a library nor a model let go of meanwhile is worth a word.
            .onFailure { if (it is VioletearException) fail("Cannot search by content", it) }
        if (withContext(Dispatchers.Main.immediate) { _state.value.off || asked?.byContent() == true }) relist(l)
    }

    /** List the closest matches again as the job looks at more photos, for as long as this runs. */
    suspend fun followIndex() = Content.looked.drop(1).collect {
        library?.let { if (asked?.byContent() == true) relist(it) }
        delay(3_000)
    }

    /** How far the library open is indexed for Search by Content, `null` while that is off. */
    suspend fun indexed(): ContentCount? {
        val l = library ?: return null
        return withContext(Dispatchers.IO) { runCatching { l.contentCount() }.getOrNull() }
    }

    /** Give [photos] [stars], 0 taking them away, in their sidecars and those of their partners. */
    fun rate(photos: List<PhotoRow>, stars: Int) =
        edit(photos, "rate", { it.rated(stars) }) { l, files -> l.rate(files, stars.toUByte()) }

    /** Pick, reject or unflag [photos], as [rate] writes. */
    fun flag(photos: List<PhotoRow>, flag: Flag) =
        edit(photos, "flag", { it.flagged(flag) }) { l, files -> l.flag(files, flag) }

    /** Show [change] of [photos] at once and [write] it, or list them as they are and say why it failed. */
    private fun edit(
        photos: List<PhotoRow>,
        what: String,
        change: (PhotoRow) -> PhotoRow,
        write: (PhotoLibrary, List<String>) -> Unit,
    ) {
        val l = library ?: return
        val edit = Edit(photos.mapTo(HashSet()) { it.rel }, change = change)
        pending += edit
        _state.update(::edited)
        writes.launch {
            val failed = work.withLock {
                withContext(Dispatchers.IO) {
                    photos.mapNotNull { photo -> runCatching { write(l, photo.files) }.exceptionOrNull()?.let { photo to it } }
                }
            }
            pending -= edit
            refused(l, "Cannot $what %s", failed)
        }
    }

    /** Move [photos] and their partners to Android's trash, their sidecars staying for a restore ([Trash]). */
    fun trash(photos: List<PhotoRow>) {
        val l = library ?: return
        val root = File(_state.value.root ?: return)
        val edit = Edit(photos.mapTo(HashSet()) { it.rel }, trashed = true) { null }
        pending += edit
        _state.update(::edited)
        writes.launch {
            val failed = work.withLock {
                withContext(Dispatchers.IO) {
                    photos.mapNotNull { photo ->
                        runCatching {
                            for (rel in photo.files) trash.put(root.resolve(rel), l.sidecars(rel).map(::File))
                        }.exceptionOrNull()?.let { photo to it }
                    }
                }
            }
            if (failed.isNotEmpty()) pending -= edit
            refused(l, "Cannot move %s to the trash", failed)
            // The walk takes the rows out of the index.
            if (library === l) rescan()
        }
    }

    /** List the photos of [l] as they are where some of a change [failed], and say so in the words of [what] with why the first did. */
    private suspend fun refused(l: PhotoLibrary, what: String, failed: List<Pair<PhotoRow, Throwable>>) {
        val (photo, why) = failed.firstOrNull() ?: return
        val whose = if (failed.size == 1) photo.rel.substringAfterLast('/') else photos(failed.size)
        fail(what.format(whose), why)
        relist(l)
    }

    /** The files to share [photos] as, each as it is or a copy [placeless], or `null` having said why not. */
    suspend fun shared(photos: List<PhotoRow>, placeless: Boolean): List<File>? {
        val l = library ?: return null
        val root = File(_state.value.root ?: return null)
        if (!placeless) return photos.map { root.resolve(it.rel) }
        return withContext(Dispatchers.IO) {
            runCatching { copies.make(photos.map { it.rel }) { rel, dest -> l.copyWithoutPlace(rel, dest.path) } }
        }.onFailure { fail("Cannot share without the place", it) }.getOrNull()
    }

    /**
     * Open [photo] in the editor, its preview [edge] pixels long, or say why not. Edits a save
     * still holds, or a failed one kept after its screen closed, open as they stand.
     */
    suspend fun edit(photo: PhotoRow, edge: Int) {
        val file = File(_state.value.root ?: return).resolve(photo.rel)
        _editing.value?.let { kept ->
            if (kept.file == file) {
                kept.left = false
                return
            }
            if (kept.saving) return said("Cannot edit ${file.name}: ${kept.file.name} is still being saved")
            leave(kept)
        }
        // Not cut short where the photo closes meanwhile, as the pixels opened have to be let go of.
        withContext(NonCancellable) {
            withContext(Dispatchers.IO) { runCatching { Editing(file, PhotoEditor.open(file.path, edge.toUInt())) } }
                .onSuccess { it.render(original = false, whole = false, ::fail) }
        }.onSuccess {
            _editing.value = it
            it.shows = viewModelScope.launch { it.show(::fail) }
            if (!currentCoroutineContext().isActive) leave(it)
        }.onFailure { fail("Cannot edit ${file.name}", it) }
    }

    /** The editor's screen closes, and lets go of the photo unless a save goes on, which keeps the edits should it fail. */
    fun leave(editing: Editing) {
        if (editing.saving) {
            editing.left = true
            return
        }
        _editing.compareAndSet(editing, null)
        editing.shows?.cancel()
        writes.launch(Dispatchers.IO) { editing.editor.close() }
    }

    /** Save [editing] beside its photo, or [over] it, one save at a time, which lands whatever screen closes meanwhile. */
    fun save(editing: Editing, over: Boolean) {
        val root = File(_state.value.root ?: return)
        if (editing.saving) return
        editing.saving = true
        writes.launch {
            val saved = withContext(Dispatchers.IO) {
                runCatching {
                    if (over) editing.file.also { editing.editor.overwrite() } else File(editing.editor.saveCopy())
                }
            }
            editing.saving = false
            saved.onSuccess {
                said(if (over) "Saved over ${it.name}" else "Saved ${it.name} to ${it.parentFile?.name}")
                if (editing.left) leave(editing) else editing.saved = it.relativeTo(root).path
                rescan()
            }.onFailure { fail("Cannot save ${editing.file.name}", it) }
        }
    }

    /** What Details says of the photo at [rel], or `null` having said why not. */
    suspend fun details(rel: String): Details? = read("Cannot read the details") { it.details(rel) }

    /** The library's folders, for Browse. */
    suspend fun folders(): List<String> = read("Cannot list the folders") { it.folders() }.orEmpty()

    /** The library's tags with how many photos carry each, for Browse. */
    suspend fun tags(): List<Tag> = read("Cannot list the tags") { it.tags() }.orEmpty()

    /** The photos [camera] listed of its card but for the first [skip], with those marked that this library has, or `null` having said why not. */
    suspend fun shots(camera: CameraSession, skip: Int): List<CardShot>? =
        read("Cannot tell which photos the library has") { camera.cardShots(it, skip.toUInt()) }

    /** What [ask] answers of the library open, `null` having said why not. */
    private suspend fun <T> read(what: String, ask: (PhotoLibrary) -> T): T? {
        val l = library ?: return null
        return withContext(Dispatchers.IO) { runCatching { ask(l) } }.onFailure { fail(what, it) }.getOrNull()
    }

    /** Close the library and go back to the Libraries screen. */
    fun close() {
        release(library)
        library = null
        forget()
        _state.value = LibraryState()
    }

    /** Let go of what was asked of the library open until now, whose writes still land. */
    private fun forget() {
        again = false
        asked = null
        pending.clear()
        _editing.value?.let(::leave)
    }

    fun said(message: String?) = _state.update { it.copy(message = message) }

    /**
     * Apply [f] to the state on the main thread, where libraries are opened and closed, if [l] is
     * still the library open there, so what was read for one since closed changes nothing.
     */
    private suspend fun publishFor(l: PhotoLibrary, f: (LibraryState) -> LibraryState) =
        withContext(Dispatchers.Main.immediate) {
            if (library === l) _state.update(f)
        }

    /** Let go of [handle] once the writes asked for have landed, which stops its worker at the next folder it takes up. */
    private fun release(handle: PhotoLibrary?) {
        val going = handle ?: return
        writes.launch { work.withLock { withContext(Dispatchers.IO) { going.close() } } }
    }

    /** Say why [what] could not be done, and log it. */
    fun fail(what: String, e: Throwable) = said(logged(what, e))

    /** Log why [what] could not be done, in the words [failure] gives it. */
    private fun logged(what: String, e: Throwable): String =
        failure(what, e).also { Log.w(Native.TAG, it, e) }

    override fun onCleared() {
        release(library)
        library = null
        _editing.value?.let(::leave)
    }
}

/**
 * Where the index goes. It is a disposable cache, but `cacheDir` is what Android empties under pressure
 * and indexing a large library again is the one slow thing the app does, while `noBackupFilesDir`
 * survives and stays out of cloud backups.
 */
internal fun indexFolder(context: Context): String = File(context.noBackupFilesDir, "cache").path

/** Whether this lists the closest matches first. */
internal fun Narrowed.byContent(): Boolean = ranks(query)

/** Whether the app may read every folder of shared storage, which a library needs. */
internal fun hasAllFiles(): Boolean = Environment.isExternalStorageManager()
