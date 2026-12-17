package dev.fieldlog.app

import android.content.Intent
import android.content.pm.PackageManager
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class QuickEntryIntentTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext

    @Test
    fun tileIntentOpensTheNotebookWithTheNewNoteAction() {
        val intent = newNoteIntent(context)
        assertEquals(MainActivity::class.java.name, intent.component?.className)
        assertEquals(context.packageName, intent.component?.packageName)
        assertEquals(ACTION_NEW_NOTE, intent.action)
        assertEquals(NEW_NOTE_INTENT_FLAGS, intent.flags and NEW_NOTE_INTENT_FLAGS)
        assertTrue(isNewNoteLaunch(intent.action, intent.flags, restored = false))
        assertNotNull(intent.resolveActivity(context.packageManager))
    }

    @Test
    fun shortcutTargetsThisBuildsPackageAndTheTileServiceIsDeclared() {
        assertEquals(context.packageName, context.getString(R.string.shortcut_target_package))
        val tiles = context.packageManager.queryIntentServices(
            Intent("android.service.quicksettings.action.QS_TILE").setPackage(context.packageName),
            PackageManager.MATCH_ALL,
        )
        assertEquals(listOf(NewNoteTileService::class.java.name), tiles.map { it.serviceInfo.name })
    }
}
