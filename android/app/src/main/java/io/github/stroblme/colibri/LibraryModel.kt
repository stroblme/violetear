package io.github.stroblme.colibri

import android.app.Application
import android.os.Environment
import android.util.Log
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.stroblme.colibri.ffi.Event
import io.github.stroblme.colibri.ffi.PhotoLibrary
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * The library open and its listing. Every core call blocks, so each runs on [Dispatchers.IO], and
 * the library is walked again on each return to the app ([rescan]) since nothing watches it.
 */
class LibraryModel(app: Application) : AndroidViewModel(app) {
    private val _state = MutableStateFlow(LibraryState())
    val state: StateFlow<LibraryState> = _state.asStateFlow()

    val recents = Recents(app)
    val pictures = Pictures(File(app.cacheDir, "thumbnails"))

    /**
     * Where the index goes. It is a disposable cache, but `cacheDir` is what Android empties under
     * pressure and indexing a large library again is the one slow thing the app does, while
     * `noBackupFilesDir` survives and stays out of cloud backups.
     */
    private val cache = File(app.noBackupFilesDir, "cache").path

    /** Set and cleared on the main thread, which is where whatever was read for it is published. */
    @Volatile private var library: PhotoLibrary? = null

    /** [start] has run in this process, so a library closed since stays closed. */
    private var started = false

    /**
     * A return came while a walk ran, which may have listed the folder a new photo landed in
     * already, so another walk follows it. Read and written on the main thread.
     */
    private var again = false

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
        again = false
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
    private suspend fun relist(l: PhotoLibrary) {
        // ponytail: the whole library crosses the FFI at each batch of a walk. Page it, or list
        // only the days on screen, once a library is far larger than 5,000 photos.
        val rows = runCatching { withContext(Dispatchers.IO) { l.photos("") } }.getOrElse {
            val why = logged("Cannot list the photos", it)
            publishFor(l) { s -> if (s.photos.isEmpty()) s.copy(problem = why) else s }
            return
        }
        val cells = withContext(Dispatchers.Default) { cells(rows) }
        publishFor(l) {
            it.copy(photos = rows, cells = cells, problem = if (it.gone) it.problem else null)
        }
    }

    /** A walk of [l] ended, so the bar goes, unless a return asked for another meanwhile. */
    private suspend fun walked(l: PhotoLibrary) = withContext(Dispatchers.Main.immediate) {
        if (library !== l) return@withContext
        if (again) {
            again = false
            ask(l)
        } else {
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

    /** Close the library and go back to the Libraries screen. */
    fun close() {
        release(library)
        library = null
        _state.value = LibraryState()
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

    /** Let go of [handle] off the main thread, which stops its worker at the next folder it takes up. */
    private fun release(handle: PhotoLibrary?) {
        val going = handle ?: return
        Thread({ going.close() }, "library-close").start()
    }

    /** Say why [what] could not be done, and log it. */
    private fun fail(what: String, e: Throwable) = said(logged(what, e))

    /** Log why [what] could not be done, in the words [failure] gives it. */
    private fun logged(what: String, e: Throwable): String =
        failure(what, e).also { Log.w(Native.TAG, it, e) }

    override fun onCleared() {
        release(library)
        library = null
    }
}

/** Whether the app may read every folder of shared storage, which a library needs. */
internal fun hasAllFiles(): Boolean = Environment.isExternalStorageManager()
