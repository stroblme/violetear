package io.github.stroblme.violetear.camera

import java.io.IOException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext

/**
 * A camera that is connected, one operation at a time, each naming a characteristic by the 16 bits
 * of its id. An operation throws [Refused] or [Gone] where it does not succeed.
 */
interface Link {
    operator fun contains(id: Int): Boolean
    suspend fun read(id: Int): ByteArray
    suspend fun write(id: Int, value: ByteArray)
    suspend fun subscribe(id: Int, on: Boolean)

    /** What the camera said on a characteristic subscribed to, waiting [ms] for it, or `null`. */
    suspend fun listen(ms: Long): ByteArray?
}

/** The camera answered with [status], or not in time where that is `null`. */
class Refused(val status: Int?) : IOException(status?.let { "refused %#04x".format(it) } ?: "no answer")

/** The link is down, so nothing more reaches the camera. */
class Gone : IOException("the link ended")

/** Why a session ended by itself. */
enum class End {
    /** The camera offers no location link, as one that is switched off or only just coming up. */
    Absent,

    /** The camera's configuration is none this app can read. */
    Unknown,

    /** The link is not encrypted, so one side has lost the bond. */
    Unpaired,

    /** Another app or phone holds the location link. */
    Held,

    /** The camera does not take places in the state it is in. */
    Unavailable,

    /** The camera switched the location link off. */
    SwitchedOff,

    /** The camera went away, or stopped answering. */
    Lost,
}

/**
 * One session with the camera on [link], in the order the camera wants. It reads before it writes,
 * writes nothing but the lock, the switch, the position and the one subscription, and gives the
 * lock and the switch back in every way out, a cancelled one too, since a camera keeps a lock that
 * was not returned until it is switched off and on.
 *
 * [packet] is the position to send now, with the zone fields where it is told so, or `null` without
 * a fix. [clock] counts milliseconds, [sent] hears whether each turn sent a position, and [log] what
 * happened, never the position itself.
 */
class Session(
    private val link: Link,
    private val packet: (zoned: Boolean) -> ByteArray?,
    private val clock: () -> Long,
    private val sent: (Boolean) -> Unit,
    private val log: (String) -> Unit,
) {
    suspend fun run(): End {
        if (listOf(POSITION, CONFIGURATION, LOCK, SWITCH).any { it !in link }) return End.Absent
        return try {
            val zoned = zoned(configuration()) ?: return End.Unknown
            optional { subscribe(true) }
            try {
                // For the log alone, since a lock left from a session that broke off is taken anyway.
                optional { read(LOCK) }
                whileOn(LOCK) { whileOn(SWITCH) { send(zoned) } }
            } finally {
                withContext(NonCancellable) { optional { subscribe(false) } }
            }
        } catch (e: Refused) {
            when (e.status) {
                0x05, 0x0F -> End.Unpaired
                0x9F -> End.Held
                0x9D -> End.Unavailable
                else -> End.Lost
            }
        } catch (_: Gone) {
            End.Lost
        }
    }

    /** The camera's configuration, asked for twice where the first answer fails for no lack of a bond. */
    private suspend fun configuration(): ByteArray = try {
        read(CONFIGURATION)
    } catch (e: Refused) {
        if (e.status == 0x05 || e.status == 0x0F) throw e
        read(CONFIGURATION)
    }

    /**
     * Set [id] for as long as [block] runs. A lock the camera refused is another's and stays with
     * them, while one it never answered for may have been taken and goes back too.
     */
    private suspend fun whileOn(id: Int, block: suspend () -> End): End {
        var refused = false
        try {
            try {
                write(id, byteArrayOf(1))
            } catch (e: Refused) {
                refused = id == LOCK && e.status != null
                throw e
            }
            return block()
        } finally {
            if (!refused) withContext(NonCancellable) { optional { write(id, byteArrayOf(0)) } }
        }
    }

    /** Send where the phone is until the camera switches the link off. */
    private suspend fun send(zoned: Boolean): End {
        for (id in listOf(AUTO_TIME, AUTO_AREA, FIRMWARE, SETTINGS)) if (id in link) optional { read(id) }
        var first = true
        while (true) {
            val now = packet(zoned)
            if (now != null) {
                write(POSITION, now)
                if (first) {
                    first = false
                    // A link said to be off while it was still being set up means nothing.
                    do { val early = link.listen(0) } while (early != null)
                    // One body passed over the very first position it got.
                    if (offWithin(500)) return End.SwitchedOff
                    write(POSITION, packet(zoned) ?: now)
                }
            }
            sent(now != null)
            if (offWithin(if (now == null) 1_000 else 10_000) && !first) return End.SwitchedOff
        }
    }

    /** Whether the camera switches the link off in the next [ms]. */
    private suspend fun offWithin(ms: Long): Boolean {
        val end = clock() + ms
        while (true) {
            val value = link.listen((end - clock()).coerceAtLeast(0)) ?: return false
            log("${name(STATUS)} says ${hex(value)}, ${linkStatus(value) ?: "unknown"}")
            if (linkStatus(value) == LinkStatus.Off) return true
        }
    }

    private suspend fun read(id: Int): ByteArray = logged("${name(id)} read", { " ${hex(it)}" }) { link.read(id) }

    private suspend fun write(id: Int, value: ByteArray) =
        // How long a position is and never what it says.
        logged("${name(id)} written ${if (id == POSITION) "${value.size} bytes" else hex(value)}") { link.write(id, value) }

    private suspend fun subscribe(on: Boolean) =
        logged("${name(STATUS)} ${if (on) "subscribed" else "unsubscribed"}") { link.subscribe(STATUS, on) }

    private suspend fun <T> logged(what: String, answer: (T) -> String = { "" }, block: suspend () -> T): T = try {
        block().also { log(what + answer(it)) }
    } catch (e: IOException) {
        log("$what, ${e.message}")
        throw e
    }

    /** Go on without what [block] asks for where the camera does not grant it. */
    private suspend fun optional(block: suspend () -> Unit) {
        try {
            block()
        } catch (_: IOException) {
        }
    }
}

/** Read for the log alone, the firmware's version and the settings the camera lets a phone change. */
const val FIRMWARE = 0xCC0A
const val SETTINGS = 0xCC0D

private val NAMES = mapOf(
    STATUS to "status", POSITION to "position", CONFIGURATION to "configuration", LOCK to "lock", SWITCH to "switch",
    AUTO_TIME to "automatic time", AUTO_AREA to "automatic area", FIRMWARE to "firmware", SETTINGS to "settings",
)

/** The characteristic as the log names it. */
private fun name(id: Int) = "%04X %s".format(id, NAMES[id])

internal fun hex(value: ByteArray): String = value.joinToString(" ") { "%02X".format(it) }
