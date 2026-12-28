package io.github.stroblme.violetear.camera

import java.time.Instant
import java.time.ZoneId
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

internal fun bytes(hex: String): ByteArray = hex.split(' ').map { it.toInt(16).toByte() }.toByteArray()

/** What goes to the camera and what comes from it, byte for byte. Every place is made up. */
class PayloadsTest {
    /** The packet of [head] and [zone] with the zeros between them. */
    private fun packet(head: String, zone: String?) = bytes(head) + ByteArray(65) + (zone?.let(::bytes) ?: ByteArray(0))

    @Test
    fun `a position is written with its UTC time and the zone's two offsets`() {
        assertArrayEquals(
            packet("00 5D 08 02 FC 03 00 00 10 10 10 1C 16 78 07 07 03 43 31 07 EB 07 03 09 08 07", "00 3C 00 3C"),
            position(47.1234567, 11.7654321, Instant.parse("2027-07-03T09:08:07Z"), ZoneId.of("Europe/Berlin"), zoned = true),
        )
        assertArrayEquals(
            "a body without the zone fields",
            packet("00 59 08 02 FC 00 00 00 10 10 10 1C 16 78 07 07 03 43 31 07 EB 07 03 09 08 07", null),
            position(47.1234567, 11.7654321, Instant.parse("2027-07-03T09:08:07Z"), ZoneId.of("Europe/Berlin"), zoned = false),
        )
        assertArrayEquals(
            "south and west, in the southern summer",
            packet("00 5D 08 02 FC 03 00 00 10 10 10 EB DF CD CF D6 34 02 79 07 EB 01 1F 17 3B 3A", "FF 10 00 3C"),
            position(-33.7654321, -70.1234567, Instant.parse("2027-01-31T23:59:58Z"), ZoneId.of("America/Santiago"), zoned = true),
        )
        assertArrayEquals(
            "a leap day and a half-hour zone",
            packet("00 5D 08 02 FC 03 00 00 10 10 10 F8 8C A6 C0 4E 3B 29 20 07 EC 02 1D 00 00 01", "02 3A 00 00"),
            position(-12.5, 131.25, Instant.parse("2028-02-29T00:00:01Z"), ZoneId.of("Australia/Darwin"), zoned = true),
        )
        assertArrayEquals(
            "a half-hour zone west of Greenwich",
            packet("00 5D 08 02 FC 03 00 00 10 10 10 1C 29 C7 20 E0 8E FD 20 07 EB 01 05 0C 00 00", "FF 2E 00 00"),
            position(47.25, -52.75, Instant.parse("2027-01-05T12:00:00Z"), ZoneId.of("America/St_Johns"), zoned = true),
        )
    }

    @Test
    fun `what is no place on Earth is no packet`() {
        for ((latitude, longitude) in listOf(90.1 to 0.0, 0.0 to -180.1, Double.NaN to 0.0, 0.0 to Double.POSITIVE_INFINITY)) {
            assertNull(position(latitude, longitude, Instant.EPOCH, ZoneId.of("UTC"), zoned = true))
        }
    }

    @Test
    fun `a fix goes out with its own time while it is fresh, with the phone's while it is not, and not at all once it is old`() {
        val now = Instant.parse("2027-01-05T12:00:20Z")
        fun second(age: Long?) = age.let { packet(it?.let { Fix(47.25, -52.75, it) }, now, ZoneId.of("UTC"), zoned = true) }?.get(25)?.toInt()
        assertEquals(listOf(20, 13, 10, 20, 20, null, null), listOf(0L, 7_000, 10_000, 10_001, STALE, STALE + 1, null).map(::second))
    }

    @Test
    fun `the configuration says whether the zone goes along, and a short one nothing`() {
        assertEquals(true, zoned(bytes("06 10 00 9C 02 00 00")))
        assertEquals(false, zoned(bytes("06 10 00 9C 00 00")))
        assertEquals(null, zoned(bytes("06 10 00 9C")))
    }

    @Test
    fun `the camera says that the link went off, on or is there`() {
        assertEquals(
            listOf(LinkStatus.Off, LinkStatus.On, LinkStatus.Available, null),
            listOf("03 01 02 00", "03 01 02 01", "03 01 03 01", "03 01").map { linkStatus(bytes(it)) },
        )
    }

    @Test
    fun `an advertisement is walked by its tags, whatever their order and number`() {
        assertEquals(
            Advertised(version = 0x65, model = "U1", on = true, pairing = false),
            advertised(bytes("03 00 65 00 55 31 22 BA 00 23 96 AC 21 F0 00")),
        )
        assertEquals(
            Advertised(version = 0x65, model = "U1", on = false, pairing = null),
            advertised(bytes("03 00 65 00 55 31 21 B0 02 23 B7 AC")),
        )
        assertEquals("no camera", null, advertised(bytes("02 00 65 00 55 31")))
        assertEquals("cut short", null, advertised(bytes("03 00 65")))
    }

    @Test
    fun `an id becomes the camera's own service and the standard characteristic`() {
        assertEquals("8000dd00-dd00-ffff-ffff-ffffffffffff", serviceOf(0xDD11).toString())
        assertEquals("0000dd11-0000-1000-8000-00805f9b34fb", characteristic(0xDD11).toString())
    }
}
