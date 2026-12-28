package io.github.stroblme.violetear

import io.github.stroblme.violetear.ffi.VioletearException
import io.github.stroblme.violetear.ffi.Flag
import io.github.stroblme.violetear.ffi.PhotoRow

data class LibraryState(
    /** The library open or opening, by the path it was opened as. */
    val root: String? = null,
    /** [root] is opening, so its index is not up yet. */
    val opening: Boolean = false,
    /** A walk is running, the first or a rescan's, so the list may still change. */
    val walking: Boolean = false,
    /** The worker ended, so nothing reads the library until it opens again. */
    val gone: Boolean = false,
    /** What Browse narrowed the photos to, `null` for the whole library. */
    val narrowed: Narrowed? = null,
    /** [narrowed] is a search by content whose words are being worked out, with no photo listed yet. */
    val searching: Boolean = false,
    /** [narrowed] is a search by content while that is off. */
    val off: Boolean = false,
    /** The photos, newest first, the undated last, or the closest match first. */
    val photos: List<PhotoRow> = emptyList(),
    /** [photos] as the grid lays them out. */
    val cells: List<Cell> = emptyList(),
    /** What went wrong, which the screen says where no photo is listed. */
    val problem: String? = null,
    /** What the `Snackbar` says next. */
    val message: String? = null,
)

/** A folder, a tag or a search the grid shows alone, [title] naming it and [query] finding it. */
data class Narrowed(val title: String, val query: String)

/** What the grid shows in one place, a capture day's header or a photo. */
sealed interface Cell {
    /** [day] as `YYYY-MM-DD`, `null` over the photos with no capture time, or [CLOSEST]. */
    data class Day(val day: String?) : Cell

    /** The photo [at] its place among the photos listed. */
    data class Photo(val at: Int) : Cell
}

/** Stands for a day over photos that come the closest match first, whose own days say nothing of the order. */
const val CLOSEST = "Closest matches"

/** Whether these list the [CLOSEST] matches. */
internal val List<Cell>.closest: Boolean get() = (firstOrNull() as? Cell.Day)?.day == CLOSEST

/** [photos], newest first as the core lists them, each day's under its header, or the [closest] first under one. */
internal fun cells(photos: List<PhotoRow>, closest: Boolean = false): List<Cell> = cells(photos) { if (closest) CLOSEST else it.day }

/** [photos] in the order they come, those of one [day] after another under its header. */
internal fun <T> cells(photos: List<T>, day: (T) -> String?): List<Cell> = buildList(photos.size + photos.size / 8) {
    photos.forEachIndexed { at, photo ->
        if (at == 0 || day(photos[at - 1]) != day(photo)) add(Cell.Day(day(photo)))
        add(Cell.Photo(at))
    }
}

/** A photo's files, its partners' too, which its rating, its flag and the trash reach. */
val PhotoRow.files: List<String> get() = listOf(rel) + partners

/** The photo with [stars], which lift a reject, as the core writes them (`Meta::set_rating`). */
internal fun PhotoRow.rated(stars: Int): PhotoRow =
    copy(stars = stars.toUByte(), flag = if (flag == Flag.REJECT) Flag.NONE else flag)

/** The photo with [flag], a reject taking the stars, as the core writes it (`Meta::set_flag`). */
internal fun PhotoRow.flagged(flag: Flag): PhotoRow =
    copy(flag = flag, stars = if (flag == Flag.REJECT) 0u else stars)

/** [n] photos in words. */
fun photos(n: Int): String = if (n == 1) "1 photo" else "$n photos"

/** [what] could not be done, with the core's reason where it gave one, a panic's message too. */
fun failure(what: String, e: Throwable): String {
    val why = (e as? VioletearException.Failed)?.reason ?: e.message
    return if (why.isNullOrBlank()) what else "$what: $why"
}
