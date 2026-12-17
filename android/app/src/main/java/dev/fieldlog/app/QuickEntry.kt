package dev.fieldlog.app

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService

/** The intent action that opens the new-note editor, used by the app shortcut and the Quick Settings tile. */
internal const val ACTION_NEW_NOTE = "dev.fieldlog.app.action.NEW_NOTE"

/** Flags that bring the existing notebook forward instead of stacking a second one. */
internal const val NEW_NOTE_INTENT_FLAGS =
    Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP

/**
 * Whether a launch with [action] and [flags] asks for the new-note editor.
 * A [restored] activity and a launch from recents replay the original intent, so they do not open another editor.
 */
internal fun isNewNoteLaunch(action: String?, flags: Int, restored: Boolean): Boolean =
    action == ACTION_NEW_NOTE && !restored && flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY == 0

/** The explicit intent that opens the notebook's new-note editor. */
internal fun newNoteIntent(context: Context): Intent =
    Intent(context, MainActivity::class.java).setAction(ACTION_NEW_NOTE).addFlags(NEW_NOTE_INTENT_FLAGS)

/** A Quick Settings tile that opens the new-note editor and collapses the panel. */
class NewNoteTileService : TileService() {
    override fun onStartListening() {
        super.onStartListening()
        qsTile?.apply {
            state = Tile.STATE_INACTIVE
            updateTile()
        }
    }

    override fun onClick() {
        super.onClick()
        // Notes stay private on a locked device, so the tile opens the editor only after unlocking.
        if (isLocked) unlockAndRun(::openNewNote) else openNewNote()
    }

    private fun openNewNote() {
        val intent = newNoteIntent(this)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startActivityAndCollapse(
                PendingIntent.getActivity(
                    this,
                    0,
                    intent,
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
                ),
            )
        } else {
            startActivityAndCollapseBelowApi34(intent)
        }
    }

    // Android 13 and earlier only offer the Intent overload, and the caller uses it only there.
    @SuppressLint("StartActivityAndCollapseDeprecated")
    @Suppress("DEPRECATION")
    private fun startActivityAndCollapseBelowApi34(intent: Intent) = startActivityAndCollapse(intent)
}
