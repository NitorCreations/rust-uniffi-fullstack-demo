package dev.fieldlog.app

import android.location.LocationManager
import android.os.Build
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LocationPrecisionTest {
    @Test
    fun anApproximateGrantLabelsTheFixApproximate() {
        val approximate = attachedLocation(60.17, 24.94, LocationGrant.Approximate)
        val precise = attachedLocation(60.17, 24.94, LocationGrant.Precise)

        assertEquals(R.string.location_attached_approximate, locationLabel(approximate))
        assertEquals(R.string.location_attached, locationLabel(precise))
    }

    @Test
    fun onlyAPreciseGrantUsesGps() {
        val older = listOf(LocationManager.GPS_PROVIDER, LocationManager.NETWORK_PROVIDER)
        val sdk = Build.VERSION_CODES.R

        assertEquals(LocationManager.GPS_PROVIDER, locationProviderFor(LocationGrant.Precise, older, sdk))
        assertEquals(LocationManager.NETWORK_PROVIDER, locationProviderFor(LocationGrant.Approximate, older, sdk))
        assertNull(locationProviderFor(LocationGrant.Approximate, listOf(LocationManager.GPS_PROVIDER), sdk))
        assertNull(locationProviderFor(LocationGrant.None, older, sdk))
        assertEquals(
            LocationManager.FUSED_PROVIDER,
            locationProviderFor(
                LocationGrant.Approximate,
                older + LocationManager.FUSED_PROVIDER,
                Build.VERSION_CODES.S,
            ),
        )
    }
}
