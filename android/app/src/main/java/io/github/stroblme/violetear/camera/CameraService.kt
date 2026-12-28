package io.github.stroblme.violetear.camera

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.bluetooth.BluetoothAdapter
import android.companion.CompanionDeviceService
import android.companion.DevicePresenceEvent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.location.LocationManager
import android.os.Build
import androidx.annotation.RequiresApi
import io.github.stroblme.violetear.MainActivity
import io.github.stroblme.violetear.R

/**
 * What Android binds while it sees the camera, and the foreground service that holds the link, with
 * its notification, only while the camera is tried or linked.
 */
@RequiresApi(Build.VERSION_CODES.BAKLAVA)
class CameraService : CompanionDeviceService() {
    private val switched = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            Camera.switched(context)
        }
    }

    override fun onCreate() {
        super.onCreate()
        registerReceiver(switched, IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED).apply { addAction(LocationManager.MODE_CHANGED_ACTION) })
        // Android binds the service again where the app ended with the camera in range, as at an
        // update, but does not say again that the camera is there.
        if (Camera.fresh) Camera.attempt(this)
    }

    override fun onDestroy() {
        unregisterReceiver(switched)
        super.onDestroy()
    }

    override fun onDevicePresenceEvent(event: DevicePresenceEvent) {
        when (event.event) {
            DevicePresenceEvent.EVENT_BLE_APPEARED -> Camera.appeared(this)
            DevicePresenceEvent.EVENT_BLE_DISAPPEARED -> Camera.disappeared()
        }
    }

    // Sticky, so that a link goes on where Android ended the app meanwhile. It then starts the service
    // without an intent, and `onCreate` has tried the camera already, if nothing is missing by now.
    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent == null) {
            stopSelf(startId)
            return START_STICKY
        }
        startForeground(NOTE, note(Camera.standing.value), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE or ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION)
        Camera.link(this)
        return START_STICKY
    }

    private var said: String? = null

    /** Say how it stands in the notification, which Android is only given where the words change. */
    fun show(standing: Standing) {
        if (Camera.line(this, standing) != said) getSystemService(NotificationManager::class.java).notify(NOTE, note(standing))
    }

    /** Leave the foreground, and Android's list of services unless the camera is still in range. */
    fun end() {
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun note(standing: Standing): Notification {
        val notifications = getSystemService(NotificationManager::class.java)
        notifications.createNotificationChannel(NotificationChannel(CHANNEL, "Place in photos", NotificationManager.IMPORTANCE_LOW))
        val open = Intent(this, MainActivity::class.java).putExtra(MainActivity.SETTINGS, true)
            // Into the window that is open already, where there is one.
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        val line = Camera.line(this, standing)
        said = line
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_place)
            .setContentTitle("Place in photos")
            .setContentText(line)
            .setContentIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
            .setOngoing(true)
            .build()
    }

    private companion object {
        const val NOTE = 1
        const val CHANNEL = "camera"
    }
}

/** The pause before the next try is over. */
@RequiresApi(Build.VERSION_CODES.BAKLAVA)
class Retry : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = Camera.attempt(context)
}
