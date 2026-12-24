package io.github.stroblme.colibri.remote

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.os.IBinder
import android.os.PowerManager
import io.github.stroblme.colibri.MainActivity
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.photos
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch

/**
 * Keeps the app going while the camera is connected or shots wait to be saved, with the app in the
 * background and the screen off, and says so in one notification.
 */
class RemoteService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val awake by lazy {
        getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "colibri:remote").apply { setReferenceCounted(false) }
    }
    private var said: Pair<String, String>? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == END) {
            Remote.end()
            return START_NOT_STICKY
        }
        val first = said == null
        said = words(Remote.state.value)
        startForeground(NOTE, note(Remote.state.value), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        if (first) scope.launch { Remote.state.collect(::follow) }
        // The session is gone with the process, so there is nothing to start again for.
        return START_NOT_STICKY
    }

    private fun follow(state: RemoteState) {
        // The session asks the camera all the time, which a sleeping phone would not do.
        if (state.link == Link.Down) awake.release() else awake.acquire()
        if (state.done) {
            val lost = state.dropped && !Remote.front
            if (lost) notify(state)
            stopForeground(if (lost) STOP_FOREGROUND_DETACH else STOP_FOREGROUND_REMOVE)
            stopSelf()
        } else if (words(state) != said) {
            notify(state)
        }
    }

    override fun onDestroy() {
        scope.cancel()
        awake.release()
    }

    private fun notify(state: RemoteState) {
        said = words(state)
        getSystemService(NotificationManager::class.java).notify(NOTE, note(state))
    }

    /** What the notification says, its title and its text. */
    private fun words(state: RemoteState): Pair<String, String> {
        val camera = state.camera?.model ?: "the camera"
        return when {
            state.waiting != null -> "${photos(state.waiting.shots.toInt())} not saved yet" to state.waiting.why
            state.link == Link.Connecting -> "Connecting to $camera" to ""
            state.link == Link.Up -> "Connected to $camera" to "What you photograph lands in ${Remote.library}"
            state.link == Link.Ending -> "Disconnecting from $camera" to ""
            else -> "The camera went away" to "What you photograph stays on it. Tap to connect again."
        }
    }

    private fun note(state: RemoteState): Notification {
        val notifications = getSystemService(NotificationManager::class.java)
        notifications.createNotificationChannel(NotificationChannel(CHANNEL, "Remote control", NotificationManager.IMPORTANCE_LOW))
        val open = Intent(this, MainActivity::class.java).putExtra(MainActivity.CAMERA, true)
            // Into the window that is open already, where there is one.
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        val (title, text) = words(state)
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_camera)
            .setContentTitle(title)
            .setContentText(text)
            // Apart from the place in photos' own by its number, since Android compares no extras.
            .setContentIntent(PendingIntent.getActivity(this, NOTE, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
            .setOngoing(!state.done)
            .setAutoCancel(state.done)
            .apply {
                if (state.link == Link.Connecting || state.link == Link.Up) {
                    val end = PendingIntent.getService(this@RemoteService, 0, Intent(this@RemoteService, RemoteService::class.java).setAction(END), PendingIntent.FLAG_IMMUTABLE)
                    addAction(Notification.Action.Builder(null as Icon?, "Disconnect", end).build())
                }
            }
            .build()
    }

    companion object {
        /** The place in photos has the first. */
        private const val NOTE = 2
        private const val CHANNEL = "remote"
        private const val END = "end"

        /** Take away what is left of a session that ended, as its screen says it now. */
        fun clear(context: Context) {
            if (Remote.state.value.done) context.getSystemService(NotificationManager::class.java).cancel(NOTE)
        }
    }
}
