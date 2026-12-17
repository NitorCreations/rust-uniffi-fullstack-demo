package dev.fieldlog.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.fieldlog_core.ErrorReport

class SupportDetailsTest {
    private val id = "0f6c1a52-3b1c-4c56-9c7e-0a4d5d2f8b11"
    private val failed = ErrorReport("SERVER_ERROR", 500u, "server error 500: database error", id)
    private val offline = ErrorReport("UNAVAILABLE", null, "network error: offline", null)

    @Test
    fun theReferenceIsTheStartOfTheRequestId() {
        assertEquals("0f6c1a52", failed.reference())
        assertNull(offline.reference())
    }

    @Test
    fun onlyDebugBuildsShowTechnicalDetails() {
        assertNull(failed.debugText(showsEverything = false))
        assertNull(offline.debugText(showsEverything = false))
        assertEquals(
            "code: SERVER_ERROR\nstatus: 500\ndetail: server error 500: database error\nrequest ID: $id",
            failed.debugText(showsEverything = true),
        )
        assertEquals(
            "code: UNAVAILABLE\ndetail: network error: offline",
            offline.debugText(showsEverything = true),
        )
    }

    @Test
    fun aReportIsShownOnlyWithItsOwnMessage() {
        val failure = RequestFailure(R.string.network_error, failed)
        assertEquals(failed, failure.reportFor(R.string.network_error))
        assertNull(failure.reportFor(R.string.offline_queue_failed))
        assertNull(null.reportFor(R.string.network_error))
    }
}
