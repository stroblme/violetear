package io.github.stroblme.violetear.camera

import java.nio.ByteBuffer
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import java.util.UUID
import kotlin.math.roundToInt

/** The company a Sony camera's advertisement stands under. */
const val SONY = 0x012D

/** How such an advertisement starts where it is a camera's. */
val CAMERA = byteArrayOf(0x03, 0x00)

/** What the location link is made of, by the 16 bits of each characteristic's id. */
const val STATUS = 0xDD01
const val POSITION = 0xDD11
const val CONFIGURATION = 0xDD21
const val LOCK = 0xDD30
const val SWITCH = 0xDD31
const val AUTO_TIME = 0xDD32
const val AUTO_AREA = 0xDD33

/** The characteristic's id in full. */
fun characteristic(id: Int): UUID = UUID.fromString("%08x-0000-1000-8000-00805f9b34fb".format(id))

/** The service that holds it, which Sony numbers by the id's upper half. */
fun serviceOf(id: Int): UUID = (id shr 8).let { UUID.fromString("8000%02x00-%02x00-ffff-ffff-ffffffffffff".format(it, it)) }

/** Where the phone was [age] milliseconds ago, in WGS-84 degrees. */
class Fix(val latitude: Double, val longitude: Double, val age: Long)

/** Up to this age a fix goes out with its own time. */
private const val FRESH = 10_000L

/** Beyond this age a fix is nothing the phone still stands at, two minutes being 3 km on a motorway. */
const val STALE = 120_000L

/**
 * What [POSITION] is told [now], always true: a fresh fix with its own time, an older one of a
 * phone standing still with the phone's, and `null` for none or one too old, so that the camera
 * shows that it has no position.
 */
fun packet(fix: Fix?, now: Instant, zone: ZoneId, zoned: Boolean): ByteArray? {
    if (fix == null || fix.age > STALE) return null
    return position(fix.latitude, fix.longitude, if (fix.age <= FRESH) now.minusMillis(fix.age) else now, zone, zoned)
}

/**
 * A place and its moment as the camera takes them, in UTC beside the zone's two offsets where the
 * body asked for them ([zoned]), and `null` for what is no place on Earth.
 */
internal fun position(latitude: Double, longitude: Double, at: Instant, zone: ZoneId, zoned: Boolean): ByteArray? {
    // Not a number is in no range either.
    if (latitude !in -90.0..90.0 || longitude !in -180.0..180.0) return null
    val utc = at.atOffset(ZoneOffset.UTC)
    val packet = ByteBuffer.allocate(if (zoned) 95 else 91)
    packet.putShort((packet.capacity() - 2).toShort())
    packet.put(byteArrayOf(0x08, 0x02, 0xFC.toByte(), if (zoned) 0x03 else 0x00, 0x00, 0x00, 0x10, 0x10, 0x10))
    packet.putInt((latitude * 1e7).roundToInt()).putInt((longitude * 1e7).roundToInt())
    packet.putShort(utc.year.toShort())
    for (part in listOf(utc.monthValue, utc.dayOfMonth, utc.hour, utc.minute, utc.second)) packet.put(part.toByte())
    if (zoned) {
        packet.position(91)
        packet.putShort((zone.rules.getStandardOffset(at).totalSeconds / 60).toShort())
        packet.putShort(zone.rules.getDaylightSavings(at).toMinutes().toShort())
    }
    return packet.array()
}

/** Whether the body takes a position with the zone fields, and `null` for an answer too short to say. */
fun zoned(configuration: ByteArray): Boolean? = configuration.getOrNull(4)?.let { it.toInt() and 0x02 != 0 }

/** What the camera says on [STATUS] of the location link. */
enum class LinkStatus { Off, On, Available }

fun linkStatus(value: ByteArray): LinkStatus? = when (value.toList()) {
    listOf<Byte>(3, 1, 2, 0) -> LinkStatus.Off
    listOf<Byte>(3, 1, 2, 1) -> LinkStatus.On
    listOf<Byte>(3, 1, 3, 1) -> LinkStatus.Available
    else -> null
}

/**
 * What a camera advertises of itself, `null` where it leaves a part out. Neither says for sure that
 * it is on or shows its Pairing screen, since bodies differ, so they serve the log alone.
 */
data class Advertised(val version: Int, val model: String, val on: Boolean?, val pairing: Boolean?)

/** Read the bytes after the company's id, which start as [CAMERA] does, and `null` for any other device. */
fun advertised(data: ByteArray): Advertised? {
    if (data.size < 6 || !data.copyOf(2).contentEquals(CAMERA)) return null
    // Groups of a tag and two bytes, whose order and number change with the camera's state.
    val groups = (6..data.size - 3 step 3).associate { data[it].toInt() to data[it + 1].toInt() }
    fun bit(tag: Int, mask: Int) = groups[tag]?.let { it and mask != 0 }
    return Advertised(data[2].toInt() and 0xFF, String(data, 4, 2, Charsets.US_ASCII), bit(0x21, 0x40), bit(0x22, 0x40))
}
