package io.github.stroblme.colibri.remote

import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.Socket
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.withContext

/** Where a camera's SSH server listens. */
private const val PORT = 22

/** How long a host has to take a connection, a few times what one on a Wi-Fi that saves power needs. */
private const val ANSWER_MS = 1000

/**
 * What Android names the interfaces of a Wi-Fi and of a hotspot. The app is told of no hotspot, so
 * it goes by the names it knows, and a mobile network's or a VPN's is none of them.
 */
private val WIFI = Regex("(s?wlan|softap|ap).*")

/** The hosts asked at once. */
private val asking = Dispatchers.IO.limitedParallelism(48)

/** An address this phone has [on] an interface, in a network of [prefix] bits. */
internal class Own(val on: String, val address: InetAddress, val prefix: Int) {
    /** The other hosts of the network where it is a Wi-Fi or a hotspot, at most the /24 around this phone and private addresses alone. */
    fun hosts(): List<InetAddress> {
        if (!WIFI.matches(on) || address !is Inet4Address || !address.isSiteLocalAddress) return emptyList()
        val size = 1 shl (32 - prefix.coerceIn(24, 32))
        val bytes = address.address
        val last = bytes[3].toInt() and 0xff
        val first = last / size * size
        // Without the network's own address and the broadcast's.
        return (first + 1 until first + size - 1).filter { it != last }
            .map { host -> InetAddress.getByAddress(bytes.copyOf().also { it[3] = host.toByte() }) }
    }
}

/** The hosts beside this phone in its Wi-Fi and on its hotspot, but for a network whose connections a VPN takes. */
internal fun around(): List<String> = NetworkInterface.getNetworkInterfaces().toList().filter { it.isUp }
    .flatMap { on -> on.interfaceAddresses.map { Own(on.name, it.address, it.networkPrefixLength.toInt()) } }
    .flatMap { own -> own.hosts().takeIf { it.isNotEmpty() && direct(own.address, it[0]) }.orEmpty() }
    .map { it.hostAddress!! }

/**
 * The hosts [around] that take a connection where a camera does, or `null` where the phone is in no
 * network to look in. They are sent nothing.
 */
suspend fun search(): List<String>? = withContext(asking) {
    val hosts = around().ifEmpty { return@withContext null }
    hosts.map { async { it.takeIf { answers(InetSocketAddress(it, PORT)) } } }.awaitAll().filterNotNull()
}

/** Whether what this phone sends [to] a host leaves [from] its address in that network, and not through a VPN. */
private fun direct(from: InetAddress, to: InetAddress): Boolean =
    // Connecting a datagram socket only looks the way up.
    runCatching { DatagramSocket().use { it.connect(to, PORT); it.localAddress == from } }.getOrDefault(false)

/** Whether something takes a connection at [address], which is sent nothing. */
internal fun answers(address: InetSocketAddress): Boolean = runCatching { Socket().use { it.connect(address, ANSWER_MS) } }.isSuccess
