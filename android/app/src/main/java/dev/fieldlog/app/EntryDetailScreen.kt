package dev.fieldlog.app

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.widget.Toast
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.formatCoordinates
import uniffi.fieldlog_core.shareText
import uniffi.fieldlog_core.sharedPhotoName
import java.io.File
import java.util.Locale

/**
 * A saved note with its share, edit, and delete actions, sized to fill a list-detail or map side pane.
 * [onClose] adds a navigation icon, a back arrow when the pane covers the window or a close icon beside other content.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EntryDetailPane(
    entry: LogEntry,
    state: FieldlogUiState,
    onEdit: () -> Unit,
    onDelete: () -> Unit,
    loadPhoto: suspend (photoId: String) -> ByteArray,
    loadAudio: suspend (audioId: String) -> ByteArray,
    onClose: (() -> Unit)?,
    closeIsBack: Boolean,
) {
    val context = LocalContext.current
    val hasPending = state.hasPendingEdit(entry.id)
    val shownDate = entryDate(entry)
    val scope = rememberCoroutineScope()
    var preparingShare by remember(entry.id) { mutableStateOf(false) }
    Column(Modifier.fillMaxSize()) {
        TopAppBar(
            title = { Text(stringResource(R.string.entry_detail), maxLines = 1, overflow = TextOverflow.Ellipsis) },
            navigationIcon = {
                if (onClose != null) {
                    val (icon, label) = closeIcon(closeIsBack)
                    IconButton(onClick = onClose) { Icon(icon, stringResource(label)) }
                }
            },
            actions = {
                IconButton(
                    enabled = !preparingShare,
                    onClick = {
                        if (!entry.hasPhoto) {
                            shareEntry(context, entry, shownDate, photos = emptyList())
                        } else {
                            preparingShare = true
                            scope.launch {
                                val photos = try {
                                    prepareSharedPhotos(context, entry, loadPhoto)
                                } finally {
                                    preparingShare = false
                                }
                                shareEntry(context, entry, shownDate, photos)
                            }
                        }
                    },
                ) {
                    Icon(Icons.Default.Share, stringResource(R.string.share_note))
                }
                TextButton(enabled = !state.isMutating && !hasPending, onClick = onEdit) {
                    Text(stringResource(R.string.edit))
                }
                IconButton(
                    // A note with a queued edit can still be deleted, because its queued delete replaces the edit.
                    enabled = !state.isMutating && !(state.offlineEnabled && state.isRefreshing && !hasPending),
                    onClick = onDelete,
                ) {
                    Icon(Icons.Default.Delete, stringResource(R.string.delete_entry))
                }
            },
        )
        if (hasPending) {
            Text(
                stringResource(R.string.offline_pending_edit),
                Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        key(state.backendOverride, state.accountScope, entry.id) {
            EntryDetail(entry, state.photoRevision, state.loadMapsByDefault, loadPhoto, loadAudio, Modifier.weight(1f))
        }
    }
}

@Composable
internal fun EntryDetail(
    entry: LogEntry,
    photoRevision: Int,
    loadMapsByDefault: Boolean,
    loadPhoto: suspend (photoId: String) -> ByteArray,
    loadAudio: suspend (audioId: String) -> ByteArray,
    modifier: Modifier,
) {
    val context = LocalContext.current
    Column(
        modifier = modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        SelectionContainer {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(entry.title, Modifier.semantics { heading() }, style = MaterialTheme.typography.headlineSmall)
                Text(
                    entryDate(entry),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                entry.note?.let { Text(it) }
            }
        }
        NoteTags(entry.tags)
        if (entry.hasPhoto) {
            Text(
                pluralStringResource(R.plurals.photo_total, entry.photos.size, entry.photos.size),
                Modifier.semantics {
                    heading()
                },
                style = MaterialTheme.typography.titleMedium,
            )
            key(photoRevision) { SavedPhotoGallery(entry.photos.map { it.id }, loadPhoto) }
        }
        entry.audio?.let { audio ->
            Text(
                stringResource(R.string.audio_clip),
                Modifier.semantics {
                    heading()
                },
                style = MaterialTheme.typography.titleMedium,
            )
            key(audio.id) { EntryAudioPlayer(audio.durationMs, { loadAudio(audio.id) }) }
        }
        entry.location?.let { fix ->
            Text(
                stringResource(R.string.saved_location),
                Modifier.semantics {
                    heading()
                },
                style = MaterialTheme.typography.titleMedium,
            )
            SavedCoordinates(fix)
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = {
                    val coords = formatCoordinates(fix)
                    val clipboard = context.getSystemService(ClipboardManager::class.java)
                    clipboard?.setPrimaryClip(ClipData.newPlainText(entry.title, coords))
                    Toast.makeText(context, R.string.coordinates_copied, Toast.LENGTH_SHORT).show()
                }) {
                    Text(stringResource(R.string.copy_coordinates))
                }
                OutlinedButton(onClick = {
                    val lat = String.format(Locale.US, "%.6f", fix.latitude)
                    val lon = String.format(Locale.US, "%.6f", fix.longitude)
                    val encodedTitle = Uri.encode(entry.title)
                    val uri = Uri.parse("geo:$lat,$lon?q=$lat,$lon($encodedTitle)")
                    val intent = Intent(Intent.ACTION_VIEW, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    if (!startActivityOrFalse(intent, context::startActivity)) {
                        Toast.makeText(context, R.string.maps_app_unavailable, Toast.LENGTH_SHORT).show()
                    }
                }) {
                    Text(stringResource(R.string.open_in_maps))
                }
            }
            SavedLocationMapPreview(fix, loadMapsByDefault)
        }
    }
}

/**
 * Shares the note as the core's plain text, with [shownDate] as the detail screen shows it,
 * and attaches [photos], the note's photos that could be loaded, in display order.
 */
internal fun shareEntry(context: Context, entry: LogEntry, shownDate: String, photos: List<Uri>) {
    val body = shareText(entry, shownDate)
    val intent = Intent(if (photos.size > 1) Intent.ACTION_SEND_MULTIPLE else Intent.ACTION_SEND).apply {
        type = if (photos.isEmpty()) "text/plain" else "image/jpeg"
        putExtra(Intent.EXTRA_SUBJECT, entry.title)
        putExtra(Intent.EXTRA_TEXT, body)
        when (photos.size) {
            0 -> Unit
            1 -> putExtra(Intent.EXTRA_STREAM, photos.single())
            else -> putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(photos))
        }
        photos.firstOrNull()?.let { first ->
            // The chooser and the chosen app read the photos through this grant.
            clipData = ClipData.newRawUri(entry.title, first).apply {
                photos.drop(1).forEach { addItem(ClipData.Item(it)) }
            }
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
    }
    val chooser = Intent.createChooser(intent, context.getString(R.string.share_note))
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    if (!startActivityOrFalse(chooser, context::startActivity)) {
        Toast.makeText(context, R.string.share_unavailable, Toast.LENGTH_SHORT).show()
    }
}

/** Loads and writes the note's photos for sharing, and tells the user when any of them is left out. */
private suspend fun prepareSharedPhotos(
    context: Context,
    entry: LogEntry,
    loadPhoto: suspend (photoId: String) -> ByteArray,
): List<Uri> {
    val loaded = entry.photos.mapNotNull { photo -> cancellableResult { loadPhoto(photo.id) }.getOrNull() }
    val uris = cancellableResult { SharedEntryPhotos(context).write(entry.title, loaded) }.getOrDefault(emptyList())
    if (uris.size < entry.photos.size) {
        Toast.makeText(context, R.string.share_photo_unavailable, Toast.LENGTH_SHORT).show()
    }
    return uris
}

/** Starts an activity and returns false when no app handles the intent or the system refuses to start it. */
internal fun <T> startActivityOrFalse(intent: T, start: (T) -> Unit): Boolean = try {
    start(intent)
    true
} catch (_: ActivityNotFoundException) {
    false
} catch (_: SecurityException) {
    false
}

@Composable
internal fun DeleteEntryDialog(
    entry: LogEntry,
    isDeleting: Boolean,
    canDelete: Boolean,
    confirmation: Int,
    error: Int?,
    failure: RequestFailure?,
    onDismiss: () -> Unit,
    onDelete: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(dismissOnBackPress = !isDeleting, dismissOnClickOutside = !isDeleting),
        title = { Text(stringResource(R.string.delete_entry_question)) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(confirmation, entry.title))
                error?.let { ErrorText(it, failure) }
            }
        },
        confirmButton = {
            TextButton(
                onClick = onDelete,
                enabled = canDelete,
                colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
            ) {
                Text(stringResource(if (isDeleting) R.string.deleting else R.string.delete_entry))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, enabled = !isDeleting) { Text(stringResource(R.string.cancel)) }
        },
    )
}

private fun closeIcon(isBack: Boolean): Pair<ImageVector, Int> = if (isBack) {
    Icons.AutoMirrored.Filled.ArrowBack to R.string.back
} else {
    Icons.Default.Close to R.string.close
}

/**
 * Keeps the photos being shared in the app's cache, readable by other apps only through a share grant.
 * Each share replaces the previous files, so photos do not pile up.
 */
internal class SharedEntryPhotos(private val context: Context) {
    private val directory = File(context.cacheDir, "entry-share")

    /**
     * Writes [jpegs] in order, each under a name made from [title], and returns their content URIs.
     * Each photo gets a numbered folder, so the receiving app still sees the note's title as the file name.
     */
    suspend fun write(title: String, jpegs: List<ByteArray>): List<Uri> = withContext(Dispatchers.IO) {
        directory.deleteRecursively()
        val name = sharedPhotoName(title)
        jpegs.mapIndexed { index, jpeg ->
            val folder = File(directory, (index + 1).toString())
            check(folder.isDirectory || folder.mkdirs())
            val file = File(folder, name)
            file.writeBytes(jpeg)
            FileProvider.getUriForFile(context, "${context.packageName}.entry-camera", file)
        }
    }
}
