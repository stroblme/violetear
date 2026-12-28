package io.github.stroblme.violetear.camera

import android.annotation.SuppressLint
import android.content.Context
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.location.LocationRequest
import android.os.SystemClock

/** Where the phone is, asked for every 5 s from the first [last] until [close], and at no other time. */
@SuppressLint("MissingPermission") // `Camera.missing` is asked before each try.
class Fixes(private val context: Context) : LocationListener, AutoCloseable {
    private val manager = context.getSystemService(LocationManager::class.java)
    private var asking = false
    @Volatile private var fix: Location? = null

    fun last(): Fix? {
        if (!asking) {
            asking = true
            // Android's own mix of satellites and networks, which needs no Play services.
            val provider = LocationManager.FUSED_PROVIDER.takeIf(manager::hasProvider) ?: LocationManager.GPS_PROVIDER
            fix = manager.getLastKnownLocation(provider)
            val request = LocationRequest.Builder(5_000).setQuality(LocationRequest.QUALITY_HIGH_ACCURACY).build()
            manager.requestLocationUpdates(provider, request, context.mainExecutor, this)
        }
        return fix?.let { Fix(it.latitude, it.longitude, (SystemClock.elapsedRealtimeNanos() - it.elapsedRealtimeNanos).coerceAtLeast(0) / 1_000_000) }
    }

    override fun onLocationChanged(location: Location) {
        fix = location
    }

    override fun close() = manager.removeUpdates(this)
}
