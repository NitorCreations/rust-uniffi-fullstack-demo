package dev.fieldlog.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.Instant
import java.time.ZoneId

class QuickEntryTest {
    @Test
    fun onlyAFreshNewNoteLaunchOpensTheEditor() {
        assertTrue(isNewNoteLaunch(ACTION_NEW_NOTE, NEW_NOTE_INTENT_FLAGS, restored = false))
        assertFalse(isNewNoteLaunch(ACTION_NEW_NOTE, NEW_NOTE_INTENT_FLAGS, restored = true))
        assertFalse(isNewNoteLaunch(ACTION_NEW_NOTE, LAUNCHED_FROM_HISTORY, restored = false))
        assertFalse(isNewNoteLaunch(ACTION_MAIN, 0, restored = false))
        assertFalse(isNewNoteLaunch(null, 0, restored = false))
    }

    @Test
    fun theTileAndShortcutReuseTheNotebookTask() {
        assertEquals("dev.fieldlog.app.action.NEW_NOTE", ACTION_NEW_NOTE)
        assertEquals(NEW_TASK or CLEAR_TOP or SINGLE_TOP, NEW_NOTE_INTENT_FLAGS)
    }

    @Test
    fun pickedDateAndTimeBecomeTheLocalInstantUnlessTheyMatchTheSavedMinute() {
        val zone = ZoneId.of("Europe/Helsinki")
        val saved = Instant.parse("2026-05-01T06:30:42Z")
        val dateMillis = pickerDateMillis(saved, zone)
        assertEquals(Instant.parse("2026-05-01T00:00:00Z").toEpochMilli(), dateMillis)
        assertNull(pickedObservedAt(dateMillis, 9, 30, zone, saved))
        assertEquals(Instant.parse("2026-05-01T07:00:00Z"), pickedObservedAt(dateMillis, 10, 0, zone, saved))
        assertEquals(Instant.parse("2026-05-01T06:30:00Z"), pickedObservedAt(dateMillis, 9, 30, zone, null))

        val lateEvening = Instant.parse("2026-05-01T22:30:00Z")
        assertEquals(Instant.parse("2026-05-02T00:00:00Z").toEpochMilli(), pickerDateMillis(lateEvening, zone))
    }

    private companion object {
        // Android's Intent constants, spelled out so the test needs no Android framework.
        const val ACTION_MAIN = "android.intent.action.MAIN"
        const val NEW_TASK = 0x10000000
        const val CLEAR_TOP = 0x04000000
        const val SINGLE_TOP = 0x20000000
        const val LAUNCHED_FROM_HISTORY = 0x00100000
    }
}
