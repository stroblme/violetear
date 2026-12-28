package io.github.stroblme.violetear

import io.github.stroblme.violetear.ffi.uniffiEnsureInitialized

/** The Rust core, bound before its first call. */
object Native {
    /** What the app logs under. */
    const val TAG = "violetear"

    /**
     * Bind the core now, checked against the bindings it was built with, so a library that does
     * not match them throws once at launch and not on whichever call reached a changed function
     * first. Not caught, since without the core there is no app to run.
     */
    fun setUp() = uniffiEnsureInitialized()
}
