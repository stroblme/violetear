package io.github.stroblme.violetear.camera

/**
 * When a camera that did not link is tried again, all in milliseconds. A camera in range may be
 * switched off and still answer, so the pauses grow, and nothing but a link or the camera coming
 * back after a while makes them short again.
 */
class Pauses {
    private var tries = 0

    /** Tries in a row that did not reach the camera at all. */
    private var missed = 0
    private var ended = Long.MIN_VALUE / 2
    private var pause: Long? = null

    /** The camera takes places, so the next pause is a short one. */
    fun linked() {
        tries = 0
    }

    /**
     * A try ended [now], having [reached] the camera or not, and this long after it comes the next.
     * `null` waits for the camera to appear, after a refusal only the user can do something about
     * ([hopeless]) and after two misses of a camera Android no longer sees [near]. Two, because
     * Android calls a camera gone that is only not heard for 10 s after the link to it ended.
     */
    fun failed(now: Long, reached: Boolean, near: Boolean, hopeless: Boolean = false): Long? {
        ended = now
        missed = if (reached) 0 else missed + 1
        pause = if (hopeless) null else (FIRST shl tries).coerceAtMost(LONGEST)
        tries = (tries + 1).coerceAtMost(4)
        return pause.takeIf { near || missed < 2 }
    }

    /**
     * How long to wait as the camera appears [now], `null` for not trying it at all. Android looks for
     * the camera anew after each link that ended, so one appearing soon after a try only is the one
     * just tried.
     */
    fun appeared(now: Long): Long? {
        val since = now - ended
        if (since > ECHO) tries = 0
        return if (since > ECHO || missed > 0) 0 else pause?.let { (it - since).coerceAtLeast(0) }
    }

    private companion object {
        const val FIRST = 15_000L
        const val LONGEST = 180_000L
        const val ECHO = 60_000L
    }
}
