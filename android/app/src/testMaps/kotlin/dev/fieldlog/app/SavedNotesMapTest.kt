package dev.fieldlog.app

import com.google.android.gms.common.ConnectionResult
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SavedNotesMapTest {
    @Test
    fun onlyMissingOrBrokenPlayServicesSkipTheMap() {
        assertFalse(mapsNeedPlayServices(ConnectionResult.SUCCESS))
        assertFalse(mapsNeedPlayServices(ConnectionResult.SERVICE_UPDATING))
        for (status in listOf(
            ConnectionResult.SERVICE_MISSING,
            ConnectionResult.SERVICE_DISABLED,
            ConnectionResult.SERVICE_INVALID,
            ConnectionResult.SERVICE_VERSION_UPDATE_REQUIRED,
        )) {
            assertTrue(mapsNeedPlayServices(status))
        }
    }
}
