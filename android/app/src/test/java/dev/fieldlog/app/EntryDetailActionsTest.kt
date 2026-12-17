package dev.fieldlog.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class EntryDetailActionsTest {
    @Test
    fun refusedActivitiesAreReportedAndOtherFailuresPropagate() {
        val started = mutableListOf<String>()
        assertTrue(startActivityOrFalse("share") { started += it })
        assertEquals(listOf("share"), started)
        assertFalse(startActivityOrFalse("share") { throw SecurityException("not exported") })
        assertThrows(IllegalStateException::class.java) {
            startActivityOrFalse("share") { throw IllegalStateException("bug") }
        }
    }
}
