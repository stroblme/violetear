package io.github.stroblme.colibri

import io.github.stroblme.colibri.ffi.ColibriException
import io.github.stroblme.colibri.ffi.PhotoRow

data class LibraryState(
    /** The library open or opening, by the path it was opened as. */
    val root: String? = null,
    /** [root] is opening, so its index is not up yet. */
    val opening: Boolean = false,
    /** A walk is running, the first or a rescan's, so the list may still change. */
    val walking: Boolean = false,
    /** The worker ended, so nothing reads the library until it opens again. */
    val gone: Boolean = false,
    /** The photos, newest first under their capture days. */
    val days: List<Day> = emptyList(),
    /** What went wrong, which the screen says where no photo is listed. */
    val problem: String? = null,
    /** What the `Snackbar` says next. */
    val message: String? = null,
)

/** The photos taken on [day], `YYYY-MM-DD`, by their paths in the library, `null` for those with no capture time. */
data class Day(val day: String?, val photos: List<String>)

/** [photos], newest first as the core lists them, under their capture days, the undated last. */
internal fun days(photos: List<PhotoRow>): List<Day> =
    photos.groupBy { it.day }.map { (day, rows) -> Day(day, rows.map { it.rel }) }

/** [what] could not be done, with the core's reason where it gave one, a panic's message too. */
fun failure(what: String, e: Throwable): String {
    val why = (e as? ColibriException.Failed)?.reason ?: e.message
    return if (why.isNullOrBlank()) what else "$what: $why"
}
