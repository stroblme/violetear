package io.github.stroblme.violetear.camera

import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.cancel
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * A camera without Bluetooth, which writes down what is asked of it ([done]) and lets time pass
 * only while it is listened to. [fails] answers a step by throwing, and [says] what the camera says
 * on `DD01` by the time it does.
 */
private class FakeLink(
    val has: Set<Int> = setOf(STATUS, POSITION, CONFIGURATION, LOCK, SWITCH, AUTO_TIME, AUTO_AREA),
    val configuration: String = "06 10 00 9C 02 00 00",
    val lock: String = "00",
    val says: MutableList<Pair<Long, String>> = mutableListOf(),
    val stopAt: Long = 25_000,
    val fails: (String) -> Exception? = { null },
) : Link {
    val done = mutableListOf<String>()
    var time = 0L

    private suspend fun step(name: String) {
        // Bluetooth is waited for, which a session that was stopped does no more.
        coroutineContext.ensureActive()
        done += name
        fails(name)?.let { throw it }
    }

    override fun contains(id: Int) = id in has

    override suspend fun read(id: Int): ByteArray {
        step("read %04X".format(id))
        return bytes(if (id == CONFIGURATION) configuration else if (id == LOCK) lock else "01")
    }

    override suspend fun write(id: Int, value: ByteArray) =
        step("write %04X %s".format(id, if (id == POSITION) "@$time" else value.joinToString(" ") { "%02X".format(it) }))

    override suspend fun subscribe(id: Int, on: Boolean) = step("${if (on) "hear" else "leave"} %04X".format(id))

    override suspend fun listen(ms: Long): ByteArray? {
        val next = says.firstOrNull()?.takeIf { it.first <= time + ms }
        time = next?.first?.coerceAtLeast(time) ?: (time + ms)
        // The user turns the switch off, which cancels the session wherever it is.
        if (time >= stopAt) {
            coroutineContext.cancel()
            coroutineContext.ensureActive()
        }
        return next?.let { says.removeAt(0); bytes(it.second) }
    }
}

/** The session follows the camera's order and gives back what it took in every way out. */
class SessionTest {
    private val sent = mutableListOf<Boolean>()

    /** Run a session to its end, `null` where it was stopped. */
    private fun run(link: FakeLink, packet: () -> ByteArray? = { ByteArray(95) }): End? = try {
        runBlocking { Session(link, { packet() }, { link.time }, { sent += it }, {}).run() }
    } catch (_: CancellationException) {
        null
    }

    private val whole = listOf(
        "read DD21", "hear DD01", "read DD30", "write DD30 01", "write DD31 01", "read DD32", "read DD33",
        "write DD11 @0", "write DD11 @500", "write DD11 @10500", "write DD11 @20500",
        "write DD31 00", "write DD30 00", "leave DD01",
    )

    @Test
    fun `a whole session reads first, sends the first position twice and one every 10 s, and gives all back once stopped`() {
        val link = FakeLink()
        assertEquals(null, run(link))
        assertEquals(whole, link.done)
    }

    @Test
    fun `a lock left taken is taken anyway`() {
        val link = FakeLink(lock = "01")
        run(link)
        assertEquals(whole, link.done)
    }

    @Test
    fun `whatever step fails, the lock and the switch go back where they may have been taken and the link stands`() {
        for (step in whole) for (failure in listOf(Refused(0x90), Refused(null), Gone())) {
            var failed = false
            val link = FakeLink { name ->
                // A link that is gone stays so.
                if (name == step && !failed || failed && failure is Gone) failure.also { failed = true } else null
            }
            run(link)
            val why = "$step fails with $failure, ${link.done}"
            val after = link.done.dropWhile { it != step }.drop(1)
            val locked = "write DD30 01" in link.done && !(step == "write DD30 01" && failure is Refused && failure.status != null)
            if (locked) assertEquals(why, "write DD30 00", link.done.last { it.startsWith("write") })
            if (!locked) assertTrue(why, link.done.none { it == "write DD30 00" })
            assertEquals(why, "write DD31 01" in link.done, "write DD31 00" in link.done)
            if (step == "write DD31 01") assertEquals(why, listOf("write DD31 00", "write DD30 00", "leave DD01"), after)
        }
    }

    @Test
    fun `a missing characteristic or a configuration too short to read writes nothing`() {
        for (missing in listOf(POSITION, CONFIGURATION, LOCK, SWITCH)) {
            val link = FakeLink(has = FakeLink().has - missing)
            assertEquals(End.Absent, run(link))
            assertEquals(emptyList<String>(), link.done)
        }
        val short = FakeLink(configuration = "06 10 00 9C")
        assertEquals(End.Unknown, run(short))
        assertEquals(listOf("read DD21"), short.done)
        val refused = FakeLink { if (it == "read DD21") Refused(0x90) else null }
        run(refused)
        assertEquals("read once more and no further", listOf("read DD21", "read DD21"), refused.done)
    }

    @Test
    fun `no fix sends nothing until there is one`() {
        val link = FakeLink(stopAt = 4_000)
        run(link) { if (link.time >= 3_000) ByteArray(95) else null }
        assertEquals(listOf("write DD11 @3000", "write DD11 @3500"), link.done.filter { "DD11" in it })
        assertEquals(listOf(false, false, false, true), sent)
    }

    @Test
    fun `the camera switching the link off ends it, but not before the first position was taken`() {
        val link = FakeLink(says = mutableListOf(0L to "03 01 02 00", 4_000L to "03 01 02 01", 12_000L to "03 01 02 00"))
        assertEquals(End.SwitchedOff, run(link))
        assertEquals(12_000, link.time)
        assertEquals(listOf("write DD31 00", "write DD30 00", "leave DD01"), link.done.takeLast(3))
    }

    @Test
    fun `a refusal says what stands in the way`() {
        fun lock(status: Int) = run(FakeLink { if (it == "write DD30 01") Refused(status) else null })
        assertEquals(listOf(End.Held, End.Unavailable), listOf(0x9F, 0x9D).map(::lock))
        val unpaired = FakeLink { if (it == "read DD21") Refused(0x0F) else null }
        assertEquals(End.Unpaired, run(unpaired))
        assertEquals("nothing is tried again without a bond", listOf("read DD21"), unpaired.done)
    }
}
