package io.github.stroblme.violetear

import android.content.Context

/** The libraries opened on this phone by their paths, last used first, apart from the desktop's. */
class Recents(context: Context) {
    private val prefs = context.getSharedPreferences("recents", Context.MODE_PRIVATE)

    fun list(): List<String> = prefs.getString(KEY, "").orEmpty().split('\n').filter { it.isNotEmpty() }

    /** Move [root] to the front, keeping the list to [CAP], as the desktop's recent list is kept. */
    fun touch(root: String) = prefs.edit().putString(KEY, fronted(list(), root, CAP).joinToString("\n")).apply()

    /** Take [root] off the list, as when its folder is gone. */
    fun drop(root: String) = prefs.edit().putString(KEY, (list() - root).joinToString("\n")).apply()

    /** Put [root] back at [at], the place it had before [drop] took it off. */
    fun putBack(root: String, at: Int) = prefs.edit().putString(KEY, returned(list(), root, at).joinToString("\n")).apply()

    private companion object {
        const val KEY = "libraries"
        const val CAP = 10
    }
}

/** [list] with [value] moved to its front, kept to [cap]. */
internal fun fronted(list: List<String>, value: String, cap: Int): List<String> =
    (listOf(value) + list).distinct().take(cap)

/** [list] with [value] at [at], the rest around it in their order. */
internal fun returned(list: List<String>, value: String, at: Int): List<String> =
    list.take(at) + value + list.drop(at)
