package io.github.stroblme.violetear.content

import android.app.DownloadManager
import android.app.job.JobInfo
import android.app.job.JobScheduler
import android.content.ComponentName
import android.content.Context
import android.content.pm.ApplicationInfo
import android.net.Uri
import android.util.Log
import androidx.core.content.edit
import androidx.core.net.toFile
import androidx.core.net.toUri
import io.github.stroblme.violetear.Native
import io.github.stroblme.violetear.failure
import io.github.stroblme.violetear.ffi.ContentCount
import io.github.stroblme.violetear.ffi.ContentModel
import io.github.stroblme.violetear.ffi.ModelFile
import io.github.stroblme.violetear.ffi.keepModelFile
import io.github.stroblme.violetear.ffi.modelFiles
import io.github.stroblme.violetear.photos
import io.github.stroblme.violetear.remote.barred
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** How Search by Content stands. */
sealed interface Standing {
    /** Off, with [left] bytes to download before it can go on, and [why] the last download ended. */
    data class Off(val left: Long = 0, val why: String? = null) : Standing

    /** The model is on its way, [come] of its [size] bytes so far, or [waits] for a Wi-Fi. */
    data class Coming(val come: Long, val size: Long, val waits: Boolean) : Standing

    data object On : Standing
}

/**
 * Search by Content's switch, the download of the model it takes and the one model of the process.
 *
 * Android's `DownloadManager` fetches the files and goes on without the app, and its own list of them
 * is all that is known of a download. Nobody is told as it ends, so [settle] looks, for as long as the
 * app is in front and as the job starts.
 */
object Content {
    private val _standing = MutableStateFlow<Standing>(Standing.Off())
    val standing: StateFlow<Standing> = _standing.asStateFlow()

    private val _model = MutableStateFlow<ContentModel?>(null)

    /** The model while the switch is on and its files are there. */
    val model: StateFlow<ContentModel?> = _model.asStateFlow()

    /** Counts up with each photo the job looked at and each library it is through, as there is more to find then. */
    internal val looked = MutableStateFlow(0)

    private lateinit var app: Context
    private val prefs by lazy { app.getSharedPreferences("content", Context.MODE_PRIVATE) }
    private val downloads by lazy { app.getSystemService(DownloadManager::class.java) }
    private val jobs by lazy { app.getSystemService(JobScheduler::class.java) }
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /** Held while the files, the downloads and the switch are looked at or changed. */
    private val work = Mutex()

    /** Where the model's files lie, which no other app can read, made here so that `adb push` finds it. */
    private val folder: File? get() = app.getExternalFilesDir("content/model")

    fun load(context: Context) {
        app = context.applicationContext
    }

    /** Turn the search on, which downloads the files that are not there, or off, which keeps those that are. */
    fun switch(on: Boolean) = scope.launch {
        work.withLock {
            if (on) start() else end(null)
            look()
        }
    }

    /** Keep up with the download for as long as this runs. */
    suspend fun follow() {
        settle()
        standing.map { it is Standing.Coming }.distinctUntilChanged().collectLatest { coming ->
            while (coming) {
                delay(1_000)
                settle()
            }
        }
    }

    /** Take in the files that came and say how it stands by now. */
    suspend fun settle() = withContext(Dispatchers.IO) { work.withLock { look() } }

    /** Load the part that reads a search's words, as its field opens. */
    fun loadText() = scope.launch { runCatching { model.value?.loadText() }.onFailure { Log.w(Native.TAG, "Cannot load the search model", it) } }

    /** Let go of it as the app leaves the front. */
    fun unloadText() = scope.launch { runCatching { model.value?.unloadText() } }

    private fun start() {
        prefs.edit { clear().putBoolean(ON, true) }
        runCatching { for (file in files()) if (!file.there) fetch(file) }.onFailure { end(withheld() ?: it) }
    }

    private fun files(): List<ModelFile> = folder?.let { modelFiles(it.path) }.orEmpty()

    private fun fetch(file: ModelFile) {
        val part = File(folder, "${file.name}.part")
        // One that is there would be kept, and this one named apart from it.
        part.delete()
        downloads.enqueue(
            DownloadManager.Request(address(file).toUri())
                .setTitle("Search model")
                .setDestinationUri(Uri.fromFile(part))
                .setAllowedOverMetered(false)
                // Android's own names the phone's model and its build.
                .addRequestHeader("User-Agent", "AndroidDownloadManager"),
        )
    }

    /** Where [file] is fetched from, in a debug build the server the text file `from` beside it names, where there is one. */
    private fun address(file: ModelFile): String {
        val from = File(folder, "from")
        val debug = app.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0
        return if (debug && from.exists()) from.readText().trim() + file.name else file.url
    }

    /** A file on its way, as `DownloadManager` tells of it. */
    private class Download(val id: Long, val name: String, val status: Int, val reason: Int, val come: Long, val file: Uri?)

    /** Why nothing comes where the phone withholds the network, for which `DownloadManager` refuses the app or waits. */
    private fun withheld(): Throwable? = if (barred()) Exception(BARRED) else null

    /** The app downloads nothing else, so all of its downloads are the model's. */
    private fun downloads(): List<Download> = runCatching { downloads.query(DownloadManager.Query()) }.getOrNull()?.use { row ->
        fun at(column: String) = row.getColumnIndexOrThrow(column)
        generateSequence { row.takeIf { it.moveToNext() } }.map {
            Download(
                it.getLong(at(DownloadManager.COLUMN_ID)),
                it.getString(at(DownloadManager.COLUMN_URI)).substringAfterLast('/'),
                it.getInt(at(DownloadManager.COLUMN_STATUS)),
                it.getInt(at(DownloadManager.COLUMN_REASON)),
                it.getLong(at(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR)),
                it.getString(at(DownloadManager.COLUMN_LOCAL_URI))?.toUri(),
            )
        }.toList()
    }.orEmpty()

    private fun look() {
        // Shared storage is not there, which says nothing of the files on it.
        if (folder == null) return
        val on = prefs.getBoolean(ON, false)
        if (on) {
            schedule()
            for (download in downloads()) when (download.status) {
                DownloadManager.STATUS_FAILED -> return end(Exception(broken(download.reason)))
                DownloadManager.STATUS_SUCCESSFUL -> {
                    // It has its name already where the app was ended before it let go of the download.
                    if (files().any { it.name == download.name && !it.there }) {
                        runCatching { keepModelFile(download.file!!.toFile().path, download.name) }.onFailure { return end(it) }
                    }
                    downloads.remove(download.id)
                }
            }
        }
        val files = files()
        val left = files.filter { !it.there }
        val coming = downloads()
        when {
            !on -> _standing.value = Standing.Off(left.sumOf { it.size.toLong() }, prefs.getString(WHY, null))
            files.isNotEmpty() && left.isEmpty() -> {
                if (_model.value == null) runCatching { _model.value = ContentModel.open(folder!!.path) }.onFailure { return end(it) }
                // The job may have found no model and be waiting to look again, so it is set anew to start now.
                if (_standing.value is Standing.Coming) {
                    jobs.cancel(JOB)
                    schedule()
                }
                _standing.value = Standing.On
            }
            // Its notification has a Cancel of its own, and what was cleared is not downloaded unasked.
            coming.isEmpty() -> end(withheld())
            else -> {
                val idle = coming.none { it.status == DownloadManager.STATUS_RUNNING }
                if (idle) withheld()?.let { return end(it) }
                // One that broke off is tried again after a while, whatever the network.
                val waits = idle && coming.none { it.reason == DownloadManager.PAUSED_WAITING_TO_RETRY }
                val come = files.sumOf { if (it.there) it.size.toLong() else 0 } + coming.sumOf { it.come }
                _standing.value = Standing.Coming(come, files.sumOf { it.size.toLong() }, waits)
            }
        }
    }

    /** Have Android call the job for as long as the search is on. */
    private fun schedule() {
        // It outlives a restart of the phone but no forced stop, and set anew it would end a run under way.
        // 1.0.0's outlives the update too, and it waits for the phone to lie idle, which one in use hardly does.
        if (jobs.getPendingJob(JOB)?.isRequireDeviceIdle == false) return
        jobs.schedule(
            JobInfo.Builder(JOB, ComponentName(app, IndexJob::class.java))
                .setPeriodic(PERIOD).setPersisted(true).setRequiresCharging(true)
                // Android's own wait doubles each time, up to five hours for a model that waits for a Wi-Fi.
                .setBackoffCriteria(JobInfo.DEFAULT_INITIAL_BACKOFF_MILLIS, JobInfo.BACKOFF_POLICY_LINEAR)
                .build(),
        )
    }

    /** Turn the search off, for [why] where it was not the user who did. */
    private fun end(why: Throwable?) {
        val said = why?.let { failure("Cannot download the search model", it) }
        if (said != null) Log.w(Native.TAG, said, why)
        prefs.edit { putBoolean(ON, false).putString(WHY, said) }
        // What came of a file goes with its download.
        for (download in downloads()) downloads.remove(download.id)
        jobs.cancel(JOB)
        _model.value?.close()
        _model.value = null
        _standing.value = Standing.Off(files().filter { !it.there }.sumOf { it.size.toLong() }, said)
    }

    private const val JOB = 1

    /** How often new photos are looked for while the phone charges, which costs a walk where there are none. */
    private const val PERIOD = 60 * 60 * 1000L

    private const val ON = "on"
    private const val WHY = "why"
}

/** What the switch says below it, [indexed] being how far the library open is. */
internal fun line(standing: Standing, indexed: ContentCount?): String? = when (standing) {
    is Standing.Off -> standing.why ?: if (standing.left > 0) "Downloads ${megabytes(standing.left)}" else null
    is Standing.Coming -> "${standing.come / 1_000_000} of ${megabytes(standing.size)}" + if (standing.waits) ", waiting for Wi-Fi" else ""
    Standing.On -> indexed?.run {
        if (waiting == 0u) "${photos(photos.toInt())} indexed"
        else "${photos - waiting} of ${photos(photos.toInt())} indexed, the rest while the phone charges"
    }
}

private fun megabytes(bytes: Long) = "${(bytes + 500_000) / 1_000_000} MB"

private const val BARRED = "the network is off in Violetear's Permissions"

/** Why a download failed, by the [reason] `DownloadManager` gives, an HTTP status among them. */
internal fun broken(reason: Int): String = when (reason) {
    in 400..599 -> "the server answered $reason"
    DownloadManager.ERROR_INSUFFICIENT_SPACE -> "this phone's storage is full"
    DownloadManager.ERROR_FILE_ERROR, DownloadManager.ERROR_DEVICE_NOT_FOUND -> "this phone's storage takes no file"
    else -> "it broke off"
}
