package io.github.stroblme.violetear.camera

import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.content.Context
import android.os.Build
import android.os.RemoteException
import androidx.annotation.RequiresApi
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** The camera over Android's Bluetooth, [log] told each change of the link. */
@RequiresApi(Build.VERSION_CODES.BAKLAVA)
@SuppressLint("MissingPermission") // `Camera.missing` is asked before each try.
class Gatt(private val log: (String) -> Unit) : BluetoothGattCallback(), Link {
    private var gatt: BluetoothGatt? = null

    /** An operation the stack was given, [what] telling its answer from another's. */
    private class Asked(val what: Any, val answer: CompletableDeferred<Reply> = CompletableDeferred())
    private class Reply(val status: Int, val value: ByteArray)

    @Volatile private var asked: Asked? = null

    /** Done once the link is down, which it is for good, as a new try takes a new [Gatt]. */
    private val gone = CompletableDeferred<Unit>()

    /** The link ended over a bond one side has lost, which Android tells with the link's end alone. */
    @Volatile var unpaired = false
        private set
    private val said = Channel<ByteArray>(Channel.UNLIMITED)
    private val changes = Channel<Unit>(Channel.CONFLATED)

    /** Connect to [device] with room for a whole position, or say that it cannot be reached. */
    suspend fun connect(context: Context, device: BluetoothDevice): Boolean = try {
        ask(CONNECT, REACH) {
            // Android 17 has settings for this in place of the arguments, which do the same on both.
            @Suppress("DEPRECATION")
            gatt = device.connectGatt(context, false, this, BluetoothDevice.TRANSPORT_LE)
            gatt != null
        }
        ask(MTU) { gatt?.requestMtu(517) == true }
        true
    } catch (e: Refused) {
        log("Not connected, ${e.message}")
        false
    } catch (_: Gone) {
        false
    }

    /** Learn what the camera offers, again after [changed]. */
    suspend fun discover() {
        ask(SERVICES) { gatt?.discoverServices() == true }
        // Android remembers the services of a paired camera, and one that was off back then has more by now.
        if (POSITION !in this && forget()) ask(SERVICES) { gatt?.discoverServices() == true }
        for (service in gatt?.services.orEmpty()) {
            log("Service ${short(service.uuid)} with ${service.characteristics.joinToString(" ") { short(it.uuid) }}")
        }
    }

    /**
     * Have Android learn the services anew, for which it has a call that is not public. Where that is
     * gone one day, only the camera saying that its services changed brings the new ones.
     */
    private fun forget(): Boolean =
        runCatching { BluetoothGatt::class.java.getMethod("refresh").invoke(gatt) }.getOrNull() == true

    /** Whether the camera's services changed since they were learnt, waiting [ms] for it. */
    suspend fun changed(ms: Long): Boolean =
        changes.tryReceive().isSuccess || withTimeoutOrNull(ms) { changes.receiveCatching().isSuccess } == true

    /** The link is down, as Android says, or as Bluetooth was switched off, of which it says nothing here. */
    fun end() {
        gone.complete(Unit)
        asked?.answer?.completeExceptionally(Gone())
        said.close(Gone())
        changes.close()
    }

    /** Let the camera go, however the try ended. */
    suspend fun close() = withContext(NonCancellable) {
        gatt?.disconnect()
        withTimeoutOrNull(2_000) { gone.await() }
        gatt?.close()
    }

    private fun find(id: Int): BluetoothGattCharacteristic? =
        gatt?.getService(serviceOf(id))?.getCharacteristic(characteristic(id))

    override fun contains(id: Int) = find(id) != null

    override suspend fun read(id: Int): ByteArray =
        ask(characteristic(id)) { find(id)?.let { gatt?.readCharacteristic(it) } == true }

    override suspend fun write(id: Int, value: ByteArray) {
        ask(characteristic(id)) {
            find(id)?.let { gatt?.writeCharacteristic(it, value, BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT) } == BluetoothStatusCodes.SUCCESS
        }
    }

    override suspend fun subscribe(id: Int, on: Boolean) {
        ask(SUBSCRIPTION) {
            val value = if (on) BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE else BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE
            val descriptor = find(id)?.also { gatt?.setCharacteristicNotification(it, on) }?.getDescriptor(SUBSCRIPTION)
            descriptor?.let { gatt?.writeDescriptor(it, value) } == BluetoothStatusCodes.SUCCESS
        }
    }

    override suspend fun listen(ms: Long): ByteArray? =
        said.tryReceive().getOrNull() ?: withTimeoutOrNull(ms) { said.receive() }

    /** Hand the stack an operation and wait [ms] for its answer, [what] being what that comes under. */
    private suspend fun ask(what: Any, ms: Long = ANSWER, start: () -> Boolean): ByteArray {
        if (gone.isCompleted) throw Gone()
        // The stack takes no other before it has answered the last, one given up here too.
        asked?.let { withTimeoutOrNull(ms) { it.answer.join() } ?: throw Refused(null) }
        val now = Asked(what)
        asked = now
        // The link may have ended just now, with nobody left to answer.
        if (gone.isCompleted) throw Gone()
        val started = try {
            start()
        } catch (e: RuntimeException) {
            if (e.cause !is RemoteException) throw e
            // Android's Bluetooth itself ended, and every link with it.
            end()
            throw Gone()
        }
        if (!started) {
            asked = null
            throw Refused(BluetoothGatt.GATT_FAILURE)
        }
        val reply = withTimeoutOrNull(ms) { now.answer.await() } ?: throw Refused(null)
        if (reply.status != BluetoothGatt.GATT_SUCCESS) throw Refused(reply.status)
        return reply.value
    }

    private fun answer(what: Any, status: Int, value: ByteArray = ByteArray(0)) {
        asked?.takeIf { it.what == what }?.answer?.complete(Reply(status, value))
    }

    // Android calls these on threads of its own.

    override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, state: Int) {
        if (state == BluetoothProfile.STATE_CONNECTED) {
            log("Connected, status $status")
            answer(CONNECT, status)
        } else if (state == BluetoothProfile.STATE_DISCONNECTED) {
            log("Disconnected, status $status")
            unpaired = status == BluetoothGatt.GATT_INSUFFICIENT_AUTHENTICATION
            end()
        }
    }

    override fun onMtuChanged(gatt: BluetoothGatt, mtu: Int, status: Int) {
        log("MTU $mtu, status $status")
        answer(MTU, status)
    }

    override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) = answer(SERVICES, status)

    override fun onServiceChanged(gatt: BluetoothGatt) {
        log("The camera's services changed")
        changes.trySend(Unit)
    }

    override fun onCharacteristicRead(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, value: ByteArray, status: Int) =
        answer(characteristic.uuid, status, value)

    override fun onCharacteristicWrite(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) =
        answer(characteristic.uuid, status)

    override fun onDescriptorWrite(gatt: BluetoothGatt, descriptor: BluetoothGattDescriptor, status: Int) =
        answer(descriptor.uuid, status)

    override fun onCharacteristicChanged(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, value: ByteArray) {
        said.trySend(value)
    }

    private companion object {
        const val CONNECT = "connect"
        const val MTU = "mtu"
        const val SERVICES = "services"
        val SUBSCRIPTION: UUID = characteristic(0x2902)

        /** How long an answer takes at most, below the 30 s after which Android ends the link over one. */
        const val ANSWER = 12_000L

        /** How long reaching the camera may take, which one body did in 6 s where it had been idle. */
        const val REACH = 15_000L

        /** The 16 bits that tell one id of the camera from another, `DD11` for its position. */
        fun short(id: UUID): String = id.toString().let { if (it.startsWith("0000")) it.substring(4, 8) else it.substring(4, 6) + "00" }.uppercase()
    }
}
