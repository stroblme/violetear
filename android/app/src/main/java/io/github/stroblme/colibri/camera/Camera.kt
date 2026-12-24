package io.github.stroblme.colibri.camera

import android.Manifest.permission.ACCESS_BACKGROUND_LOCATION
import android.Manifest.permission.ACCESS_FINE_LOCATION
import android.Manifest.permission.BLUETOOTH_CONNECT
import android.annotation.SuppressLint
import android.app.AlarmManager
import android.app.PendingIntent
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.bluetooth.le.ScanFilter
import android.companion.AssociationInfo
import android.companion.AssociationRequest
import android.companion.BluetoothLeDeviceFilter
import android.companion.CompanionDeviceManager
import android.companion.ObservingDevicePresenceRequest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.IntentSender
import android.content.pm.PackageManager
import android.location.LocationManager
import android.os.Build
import android.os.PowerManager
import android.os.SystemClock
import android.text.format.DateFormat
import androidx.annotation.ChecksSdkIntAtLeast
import androidx.annotation.RequiresApi
import java.io.IOException
import java.time.Instant
import java.time.LocalTime
import java.time.ZoneId
import java.time.temporal.ChronoUnit
import java.util.Date
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** What the phone lacks for reaching the camera, in the order it is asked for, and how the app says so. */
enum class Need(val line: String) {
    Nearby("Nearby devices are not allowed"),
    Precise("Precise location is not allowed"),
    Always("Location is not allowed all the time"),
    Bluetooth("Bluetooth is off"),
    Location("Location is off"),
}

/** How it stands with the camera. */
sealed interface Standing {
    /** It takes places, the last one [sent] then, and [fix] says whether the phone knows its own now. */
    data class Linked(val sent: Instant?, val fix: Boolean) : Standing

    /** It is not linked, as the last try [ended]. */
    data class Apart(val ended: End) : Standing
}

/** Android tells an app of its companion's presence like this from 16 on, and wakes it for it. */
@get:ChecksSdkIntAtLeast(api = Build.VERSION_CODES.BAKLAVA)
val placesWork: Boolean get() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA

/**
 * The one camera the phone sends its place to. That it is associated with the app is the switch
 * itself, which Android keeps, and everything here runs on the main thread.
 */
@RequiresApi(Build.VERSION_CODES.BAKLAVA)
@SuppressLint("MissingPermission") // `missing` is asked before each try.
object Camera {
    private val _standing = MutableStateFlow<Standing>(Standing.Apart(End.Lost))
    val standing: StateFlow<Standing> = _standing.asStateFlow()

    private val _lines = MutableStateFlow(emptyList<Line>())

    /** What happened, the newest last, kept in memory alone. */
    val lines: StateFlow<List<Line>> = _lines.asStateFlow()

    /** Something that happened [times] in a row, last [at] that time. */
    data class Line(val at: LocalTime, val what: String, val times: Int = 1) {
        override fun toString() = "$at $what" + if (times > 1) ", $times times" else ""
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val pauses = Pauses()
    private var job: Job? = null
    private var gatt: Gatt? = null

    /** Whether Android sees the camera. It never calls one gone that it did not call near before. */
    private var near = false

    private fun companions(context: Context) = context.getSystemService(CompanionDeviceManager::class.java)
    private fun adapter(context: Context) = context.getSystemService(BluetoothManager::class.java).adapter

    /** The camera's association, `null` while the switch is off. */
    fun association(context: Context): AssociationInfo? = companions(context).myAssociations.firstOrNull()

    private fun device(context: Context): BluetoothDevice? =
        association(context)?.deviceMacAddress?.let { adapter(context).getRemoteDevice(it.toByteArray()) }

    /** Whether the camera is chosen and this phone still has its bond with it. */
    fun bonded(context: Context): Boolean = device(context)?.bondState == BluetoothDevice.BOND_BONDED

    fun missing(context: Context): Need? {
        fun denied(permission: String) = context.checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED
        return when {
            denied(BLUETOOTH_CONNECT) -> Need.Nearby
            denied(ACCESS_FINE_LOCATION) -> Need.Precise
            denied(ACCESS_BACKGROUND_LOCATION) -> Need.Always
            adapter(context)?.isEnabled != true -> Need.Bluetooth
            !context.getSystemService(LocationManager::class.java).isLocationEnabled -> Need.Location
            else -> null
        }
    }

    /** How it stands in one line, what is missing before all else. */
    fun line(context: Context, standing: Standing): String = missing(context)?.line ?: when (standing) {
        is Standing.Linked -> {
            val sent = standing.sent?.let { DateFormat.getTimeFormat(context).format(Date.from(it)) }
            when {
                sent == null -> "Linked, no position yet"
                standing.fix -> "Linked, place sent at $sent"
                else -> "Linked, no position since $sent"
            }
        }
        is Standing.Apart -> when (standing.ended) {
            End.Held -> "Another app or phone holds the camera's location link"
            End.Unavailable -> "The camera takes no places right now"
            End.Unpaired -> "Pair the camera again"
            End.Unknown -> "This camera answers in a way Colibri does not know"
            End.Absent, End.SwitchedOff, End.Lost -> "Waiting for the camera"
        }
    }

    /** Write down what happened, never a position, an address or a name. Called on any thread. */
    fun log(what: String) = _lines.update { lines ->
        val now = LocalTime.now().truncatedTo(ChronoUnit.MILLIS)
        val last = lines.lastOrNull()
        if (last?.what == what) lines.dropLast(1) + Line(now, what, last.times + 1) else (lines + Line(now, what)).takeLast(LINES)
    }

    /**
     * Have Android find a camera and ask the user for it, in the window [onAsk] opens, then bond with
     * it and send it the place from then on. Of these only what is still missing is done, and
     * [onDone] hears why it did not work, or `null`.
     */
    fun pair(context: Context, onAsk: (IntentSender) -> Unit, onDone: (String?) -> Unit) {
        scope.launch {
            val chosen = association(context) != null || associate(context, onAsk)
            if (chosen && bond(context)) again(context)
            onDone(
                when {
                    !chosen -> "No camera was chosen."
                    bonded(context) -> null
                    else -> "The camera did not pair. Open Pairing on the camera and try again.".also { _standing.value = Standing.Apart(End.Unpaired) }
                },
            )
        }
    }

    /** Ask the user which camera it is, and answer whether one was chosen. */
    private suspend fun associate(context: Context, onAsk: (IntentSender) -> Unit): Boolean {
        val sony = ScanFilter.Builder().setManufacturerData(SONY, CAMERA).build()
        val request = AssociationRequest.Builder()
            .addDeviceFilter(BluetoothLeDeviceFilter.Builder().setScanFilter(sony).build())
            .build()
        val chosen = CompletableDeferred<Boolean>()
        log("Looking for a camera")
        companions(context).associate(request, context.mainExecutor, object : CompanionDeviceManager.Callback() {
            override fun onAssociationPending(intentSender: IntentSender) = onAsk(intentSender)

            override fun onAssociationCreated(association: AssociationInfo) {
                val said = association.associatedDevice?.bleDevice?.scanRecord?.getManufacturerSpecificData(SONY)?.let(::advertised)
                log("Camera chosen, " + (said?.run { "version %#x, model %s, says it is on %s, on its Pairing screen %s".format(version, model, on, pairing) } ?: "its advertisement unread"))
                chosen.complete(true)
            }

            override fun onFailure(error: CharSequence?) {
                log("No camera chosen, $error")
                chosen.complete(false)
            }
        })
        return chosen.await()
    }

    /**
     * Bond with the camera unless this phone has, through Creators' App or before, and answer whether
     * the two are bonded. The bond the phone has is given up first where the camera lost its half.
     */
    private suspend fun bond(context: Context): Boolean {
        val device = device(context) ?: return false
        if (_standing.value == Standing.Apart(End.Unpaired) && device.bondState == BluetoothDevice.BOND_BONDED) {
            bonding(context, device) { association(context)?.let { companions(context).removeBond(it.id) } == true }
        }
        if (device.bondState != BluetoothDevice.BOND_BONDED) bonding(context, device) { device.createBond() }
        return device.bondState == BluetoothDevice.BOND_BONDED
    }

    /** Have the bond changed by [start] and wait until it has, a minute and a half for the user's taps on both. */
    private suspend fun bonding(context: Context, device: BluetoothDevice, start: () -> Boolean) {
        val settled = CompletableDeferred<Unit>()
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                if (intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE, BluetoothDevice::class.java) != device) return
                val state = intent.getIntExtra(BluetoothDevice.EXTRA_BOND_STATE, BluetoothDevice.ERROR)
                log("Bond ${mapOf(BluetoothDevice.BOND_NONE to "none", BluetoothDevice.BOND_BONDING to "being made", BluetoothDevice.BOND_BONDED to "made")[state]}")
                if (state != BluetoothDevice.BOND_BONDING) settled.complete(Unit)
            }
        }
        context.registerReceiver(receiver, IntentFilter(BluetoothDevice.ACTION_BOND_STATE_CHANGED))
        try {
            if (start()) withTimeoutOrNull(90_000) { settled.await() } else log("Android refused to change the bond")
        } finally {
            context.unregisterReceiver(receiver)
        }
    }

    /** End the session cleanly, the watching and the association, and leave the bond, which Creators' App shares. */
    fun off(context: Context, onDone: () -> Unit) {
        scope.launch {
            job?.cancelAndJoin()
            alarms(context).cancel(retry(context))
            association(context)?.let {
                companions(context).stopObservingDevicePresence(watch(it))
                companions(context).disassociate(it.id)
            }
            _standing.value = Standing.Apart(End.Lost)
            log("Switched off")
            onDone()
        }
    }

    /** Nothing was tried since the app started. */
    var fresh = true
        private set

    /** Android sees the camera. */
    fun appeared(context: Context) {
        near = true
        if (job?.isActive == true) return
        log("The camera appeared")
        pauses.appeared(SystemClock.elapsedRealtime())?.let { later(context, it) }
    }

    /** Android sees it no more, which is wrong at times, so a try that waits is made all the same. */
    fun disappeared() {
        near = false
        log("The camera disappeared")
    }

    /** Bluetooth or location was switched off, or on, which a camera in range has been waiting for. */
    fun switched(context: Context) {
        val need = missing(context) ?: return again(context)
        log(need.line)
        if (need == Need.Bluetooth) gatt?.end()
    }

    /** Watch for the camera and try it now, with the short pauses again, as after something changed on the phone. */
    fun again(context: Context) {
        // No news to Android where it watches already.
        association(context)?.let { companions(context).startObservingDevicePresence(watch(it)) }
        pauses.linked()
        attempt(context)
    }

    private fun watch(association: AssociationInfo) =
        ObservingDevicePresenceRequest.Builder().setAssociationId(association.id).build()

    /** Start the service, which links the camera, unless something is missing. */
    fun attempt(context: Context) {
        fresh = false
        if (job?.isActive == true || association(context) == null) return
        val need = missing(context)
        if (need != null) {
            log("Not tried, ${need.line}")
            return later(context, pauses.failed(SystemClock.elapsedRealtime(), reached = false, near))
        }
        alarms(context).cancel(retry(context))
        // Until the service holds it, which is a moment after an alarm let go of its own.
        awake(context).acquire(60_000)
        context.startForegroundService(Intent(context, CameraService::class.java))
    }

    /** Try once more after [ms], or as soon as the camera appears where that is `null`. */
    private fun later(context: Context, ms: Long?) {
        alarms(context).cancel(retry(context))
        when (ms) {
            null -> log("Waiting for the camera to appear")
            0L -> attempt(context)
            else -> {
                log("Next try in ${ms / 1000} s or a little later")
                alarms(context).setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, SystemClock.elapsedRealtime() + ms, retry(context))
            }
        }
    }

    private fun alarms(context: Context) = context.getSystemService(AlarmManager::class.java)
    private fun retry(context: Context) =
        PendingIntent.getBroadcast(context, 0, Intent(context, Retry::class.java), PendingIntent.FLAG_IMMUTABLE)

    private var lock: PowerManager.WakeLock? = null
    private fun awake(context: Context) = lock ?: context.getSystemService(PowerManager::class.java)
        .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "colibri:camera")
        .also { it.setReferenceCounted(false); lock = it }

    /** Link the camera for as long as it stays, in the foreground of [service], which ends with it. */
    fun link(service: CameraService) {
        if (job?.isActive == true) return
        job = scope.launch {
            // The position goes out every 10 s, which a sleeping phone would not do.
            awake(service).acquire()
            val shown = launch { standing.collect(service::show) }
            try {
                val device = device(service) ?: return@launch
                val (reached, end) = once(service, device)
                _standing.value = Standing.Apart(end)
                val hopeless = end == End.Unknown || end == End.Unpaired
                later(service, pauses.failed(SystemClock.elapsedRealtime(), reached, near, hopeless))
            } finally {
                shown.cancel()
                service.end()
                awake(service).release()
            }
        }
    }

    /** One try, answering whether it reached the camera and how it ended. */
    private suspend fun once(context: Context, device: BluetoothDevice): Pair<Boolean, End> {
        if (device.bondState != BluetoothDevice.BOND_BONDED) return true to End.Unpaired
        val gatt = Gatt(::log).also { gatt = it }
        val fixes = Fixes(context)
        var reached = false
        var end = End.Lost
        try {
            log("Connecting")
            reached = gatt.connect(context, device)
            if (reached) do {
                gatt.discover()
                val place = { zoned: Boolean -> packet(fixes.last(), Instant.now(), ZoneId.systemDefault(), zoned) }
                end = Session(gatt, place, SystemClock::elapsedRealtime, ::sent, ::log).run()
                log("Session over, $end")
                // A camera just switched on answers before its services are there, and tells once they are.
            } while (gatt.changed(if (end == End.Absent) 5_000 else 0))
        } catch (e: IOException) {
            log("Services not learnt, ${e.message}")
        } finally {
            fixes.close()
            gatt.close()
        }
        return if (gatt.unpaired) true to End.Unpaired else reached to end
    }

    private fun sent(fix: Boolean) {
        pauses.linked()
        if (!fix) log("No position to send")
        _standing.update { Standing.Linked(if (fix) Instant.now() else (it as? Standing.Linked)?.sent, fix) }
    }

    private const val LINES = 500
}
