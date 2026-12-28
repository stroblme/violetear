package io.github.stroblme.violetear.remote

import java.net.InetAddress
import java.net.SocketException
import org.junit.Assert.assertEquals
import org.junit.Test

/** The search looks at the Wi-Fi the phone is in and at its hotspot, and at no other network. */
class SearchTest {
    private fun own(on: String, address: String, prefix: Int) = Own(on, InetAddress.getByName(address), prefix)

    private fun found(vararg own: Own) = own.flatMap { it.hosts() }.map { it.hostAddress!! }

    @Test
    fun `the other hosts of the Wi-Fi and of the hotspot are looked at, at most a 24 of each`() {
        val home = (1..254).map { "192.168.1.$it" } - "192.168.1.20"
        // A larger network is looked at around the phone alone, and a smaller one to its ends.
        val hotspot = (1..254).map { "10.47.3.$it" } - "10.47.3.1"
        assertEquals(home + hotspot, found(own("wlan0", "192.168.1.20", 24), own("ap_br_wlan2", "10.47.3.1", 16)))
        assertEquals(listOf("172.20.10.1", "172.20.10.3", "172.20.10.4"), found(own("wlan0", "172.20.10.2", 28)).take(3))
        assertEquals("172.20.10.14", found(own("swlan0", "172.20.10.2", 28)).last())
    }

    @Test
    fun `neither the mobile network nor a VPN is looked at, private as their addresses are, nor a public address`() {
        val others = listOf("rmnet1", "rmnet_data0", "v4-rmnet1", "ccmni0", "tun0", "ppp0", "ipsec0", "wg0", "lo", "p2p-wlan0-0", "rndis0")
        assertEquals(emptyList<String>(), found(*others.map { own(it, "10.20.30.40", 24) }.toTypedArray()))
        val nowhere = listOf("93.184.216.34", "100.64.3.4", "169.254.7.8", "172.32.0.1", "fe80::1", "fd00::1")
        assertEquals(emptyList<String>(), found(*nowhere.map { own("wlan0", it, 24) }.toTypedArray()))
    }

    @Test
    fun `where Android names no interfaces there is no host around the phone`() {
        assertEquals(emptyList<String>(), around { null })
        assertEquals(emptyList<String>(), around { throw SocketException("Operation not permitted") })
    }
}
