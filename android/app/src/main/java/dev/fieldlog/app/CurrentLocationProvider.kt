package dev.fieldlog.app

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.location.LocationManager
import android.os.Build
import android.os.CancellationSignal
import android.os.SystemClock
import androidx.annotation.RequiresPermission
import androidx.core.content.ContextCompat
import androidx.core.location.LocationManagerCompat
import kotlinx.coroutines.suspendCancellableCoroutine
import uniffi.fieldlog_core.EntryLocation
import kotlin.coroutines.resume

internal sealed interface EditorLocation {
    data object Idle : EditorLocation
    data object RequestingPermission : EditorLocation
    data object Capturing : EditorLocation
    data object Denied : EditorLocation
    data object Disabled : EditorLocation
    data object Unavailable : EditorLocation
    data object TimedOut : EditorLocation

    /** A captured fix, which is approximate when the user allowed only approximate location. */
    data class Attached(val fix: EntryLocation, val isApproximate: Boolean = false) : EditorLocation
}

/** The location permission the user granted, since Android lets them allow only approximate location. */
internal enum class LocationGrant { None, Approximate, Precise }

/** The permissions the editor asks for, so the user can choose precise or approximate location. */
internal val LOCATION_PERMISSIONS = arrayOf(
    Manifest.permission.ACCESS_FINE_LOCATION,
    Manifest.permission.ACCESS_COARSE_LOCATION,
)

internal fun interface CurrentLocationProvider {
    suspend fun currentLocation(): EditorLocation
}

internal class AndroidCurrentLocationProvider(private val context: Context) : CurrentLocationProvider {
    override suspend fun currentLocation(): EditorLocation = try {
        when (val grant = context.locationGrant()) {
            LocationGrant.None -> EditorLocation.Denied
            LocationGrant.Approximate, LocationGrant.Precise -> getLocationWithPermission(grant)
        }
    } catch (_: SecurityException) {
        // Permission can change between the local check and the platform request.
        EditorLocation.Denied
    }

    @RequiresPermission(anyOf = [Manifest.permission.ACCESS_COARSE_LOCATION, Manifest.permission.ACCESS_FINE_LOCATION])
    private suspend fun getLocationWithPermission(grant: LocationGrant): EditorLocation {
        val manager = context.getSystemService(LocationManager::class.java) ?: return EditorLocation.Unavailable
        if (!LocationManagerCompat.isLocationEnabled(manager)) return EditorLocation.Disabled
        val provider = locationProviderFor(grant, manager.getProviders(true), Build.VERSION.SDK_INT)
            ?: return EditorLocation.Unavailable
        return suspendCancellableCoroutine { continuation ->
            val signal = CancellationSignal()
            continuation.invokeOnCancellation { signal.cancel() }
            LocationManagerCompat.getCurrentLocation(
                manager,
                provider,
                signal,
                ContextCompat.getMainExecutor(context),
            ) { fix ->
                val isFresh = fix != null && fix.elapsedRealtimeNanos > 0 &&
                    SystemClock.elapsedRealtimeNanos() - fix.elapsedRealtimeNanos in 0L..MAX_FIX_AGE_NANOS
                continuation.resume(
                    if (fix != null && isFresh) {
                        attachedLocation(fix.latitude, fix.longitude, grant)
                    } else {
                        EditorLocation.Unavailable
                    },
                )
            }
        }
    }

    private companion object {
        const val MAX_FIX_AGE_NANOS = 15_000_000_000L
    }
}

/** The strongest location permission the user granted. */
internal fun Context.locationGrant(): LocationGrant {
    fun granted(permission: String) =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED
    return when {
        granted(Manifest.permission.ACCESS_FINE_LOCATION) -> LocationGrant.Precise
        granted(Manifest.permission.ACCESS_COARSE_LOCATION) -> LocationGrant.Approximate
        else -> LocationGrant.None
    }
}

/**
 * Picks the active provider that fits the grant.
 * The fused provider exists from Android 12, GPS needs precise location,
 * and network location works with either grant on older versions.
 */
internal fun locationProviderFor(grant: LocationGrant, enabledProviders: List<String>, sdkInt: Int): String? = when {
    grant == LocationGrant.None -> null

    sdkInt >= Build.VERSION_CODES.S && LocationManager.FUSED_PROVIDER in enabledProviders ->
        LocationManager.FUSED_PROVIDER

    grant == LocationGrant.Precise && LocationManager.GPS_PROVIDER in enabledProviders -> LocationManager.GPS_PROVIDER

    LocationManager.NETWORK_PROVIDER in enabledProviders -> LocationManager.NETWORK_PROVIDER

    else -> null
}

/** A captured fix, marked approximate unless the user granted precise location. */
internal fun attachedLocation(latitude: Double, longitude: Double, grant: LocationGrant): EditorLocation.Attached =
    EditorLocation.Attached(EntryLocation(latitude, longitude), isApproximate = grant != LocationGrant.Precise)
