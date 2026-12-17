package dev.fieldlog.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import uniffi.fieldlog_core.EntryAudioCheck
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.inspectEntryAudio
import uniffi.fieldlog_core.validateDraft

internal enum class ConflictDecision { KeepServer, Revise, Copy }

/**
 * Shows the exact submission and distinguishes a missing server note from an unsuccessful refresh.
 * It fills the detail pane of the notes list, beside the list at expanded widths and on its own otherwise.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ConflictReview(model: FieldlogViewModel, state: FieldlogUiState, save: PendingSave, onClose: () -> Unit) {
    val reviewed = save.requestId in state.conflictServerEntries
    val server = if (reviewed) {
        state.conflictServerEntries[save.requestId]
    } else {
        state.entries.find {
            it.id ==
                save.entryId
        }
    }
    key(save.requestId, reviewed, server?.revision) {
        var title by rememberSaveable { mutableStateOf(save.draft.title) }
        var note by rememberSaveable { mutableStateOf(save.draft.note.orEmpty()) }
        var useServerLocation by rememberSaveable { mutableStateOf(false) }
        var keepServerPhoto by rememberSaveable { mutableStateOf(false) }
        var keepServerAudio by rememberSaveable { mutableStateOf(false) }
        val enabled = !state.isMutating && !state.isRefreshing
        val revisionLocation = if (useServerLocation) server?.location else save.draft.location
        val revisionValid = remember(title, note, revisionLocation) {
            validateDraft(
                EntryDraft(
                    title = title,
                    note = note.ifEmpty { null },
                    location = revisionLocation,
                    tags = save.draft.tags,
                ),
            ).isEmpty()
        }
        var confirmDiscard by rememberSaveable { mutableStateOf(false) }
        val resolve = { decision: ConflictDecision ->
            model.resolveConflict(
                save.requestId,
                decision,
                server?.revision,
                title,
                note,
                useServerLocation,
                keepServerPhoto,
                keepServerAudio,
            )
        }
        val scrollBehavior = TopAppBarDefaults.pinnedScrollBehavior()
        Scaffold(
            modifier = Modifier.fillMaxSize().nestedScroll(scrollBehavior.nestedScrollConnection),
            contentWindowInsets = WindowInsets.safeDrawing,
            topBar = {
                TopAppBar(
                    scrollBehavior = scrollBehavior,
                    title = {
                        Text(
                            stringResource(R.string.conflict_review, save.draft.title),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    },
                    navigationIcon = {
                        IconButton(onClick = onClose) {
                            Icon(Icons.Default.Close, stringResource(R.string.offline_close_draft))
                        }
                    },
                )
            },
        ) { padding ->
            Column(
                Modifier
                    .padding(padding)
                    .fillMaxSize()
                    .verticalScroll(rememberScrollState())
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (save.isDelete) {
                    DeleteConflictSummary(save.draft.title)
                } else {
                    OutlinedCard(Modifier.fillMaxWidth()) {
                        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(
                                stringResource(R.string.conflict_local),
                                modifier = Modifier.semantics { heading() },
                                style = MaterialTheme.typography.titleMedium,
                            )
                            Text(save.draft.title, style = MaterialTheme.typography.titleSmall)
                            save.draft.note?.let { Text(it) }
                            NoteTags(save.draft.tags)
                            save.draft.location?.let { SavedCoordinates(it) }
                                ?: Text(
                                    stringResource(R.string.conflict_no_location),
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            when (val photo = save.photo) {
                                EntryPhotoEdit.Keep -> Text(
                                    stringResource(
                                        if (save.entryId != null) {
                                            R.string.edit_photo_will_keep
                                        } else {
                                            R.string.conflict_no_photo
                                        },
                                    ),
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )

                                is EntryPhotoEdit.Change -> QueuedPhotoChange(photo)
                            }
                            QueuedAudioChange(save.audio, isEdit = save.entryId != null)
                        }
                    }
                }
                OutlinedCard(Modifier.fillMaxWidth()) {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text(
                            stringResource(R.string.conflict_server),
                            modifier = Modifier.semantics { heading() },
                            style = MaterialTheme.typography.titleMedium,
                        )
                        if (!reviewed) {
                            Text(stringResource(R.string.conflict_needs_refresh))
                            TextButton(onClick = model::retryPending, enabled = enabled) {
                                Text(stringResource(R.string.offline_retry_sync))
                            }
                        }
                        when {
                            save.entryId == null -> Text(stringResource(R.string.conflict_unconfirmed_create))

                            reviewed && server == null -> Text(stringResource(R.string.conflict_missing))

                            server != null -> {
                                Text(server.title, style = MaterialTheme.typography.titleSmall)
                                server.note?.let { Text(it) }
                                NoteTags(server.tags)
                                server.location?.let { SavedCoordinates(it) }
                                    ?: Text(
                                        stringResource(R.string.conflict_no_location),
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                if (server.hasPhoto) {
                                    SavedPhotoGallery(server.photos.map { it.id }) { photoId ->
                                        model.loadEntryPhoto(server.id, photoId)
                                    }
                                } else {
                                    Text(
                                        stringResource(R.string.conflict_no_photo),
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                                server.audio?.let { audio ->
                                    key(audio.id) {
                                        EntryAudioPlayer(
                                            audio.durationMs,
                                            { model.loadEntryAudio(server.id, audio.id) },
                                        )
                                    }
                                } ?: Text(
                                    stringResource(R.string.conflict_no_audio),
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }
                if (reviewed && server != null && save.entryId == server.id && !save.isDelete) {
                    OutlinedCard(Modifier.fillMaxWidth()) {
                        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(
                                stringResource(R.string.conflict_revision),
                                modifier = Modifier.semantics { heading() },
                                style = MaterialTheme.typography.titleMedium,
                            )
                            OutlinedTextField(
                                value = title,
                                onValueChange = { title = it },
                                label = { Text(stringResource(R.string.entry_title)) },
                                modifier = Modifier.fillMaxWidth(),
                                singleLine = true,
                            )
                            OutlinedTextField(
                                value = note,
                                onValueChange = { note = it },
                                label = { Text(stringResource(R.string.entry_note_optional)) },
                                modifier = Modifier.fillMaxWidth(),
                                minLines = 3,
                                maxLines = 8,
                            )
                            if (save.draft.location != server.location) {
                                Row(
                                    Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = 48.dp)
                                        .toggleable(
                                            value = useServerLocation,
                                            role = Role.Checkbox,
                                            onValueChange = { useServerLocation = it },
                                        ),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Checkbox(checked = useServerLocation, onCheckedChange = null)
                                    Text(stringResource(R.string.keep_saved_location))
                                }
                            }
                            if (save.photo != EntryPhotoEdit.Keep) {
                                Row(
                                    Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = 48.dp)
                                        .toggleable(
                                            value = keepServerPhoto,
                                            role = Role.Checkbox,
                                            onValueChange = { keepServerPhoto = it },
                                        ),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Checkbox(checked = keepServerPhoto, onCheckedChange = null)
                                    Text(stringResource(R.string.keep_saved_photos))
                                }
                            }
                            if (save.audio != EntryAudioEdit.Keep) {
                                Row(
                                    Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = 48.dp)
                                        .toggleable(
                                            value = keepServerAudio,
                                            role = Role.Checkbox,
                                            onValueChange = { keepServerAudio = it },
                                        ),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Checkbox(checked = keepServerAudio, onCheckedChange = null)
                                    Text(stringResource(R.string.keep_server_audio))
                                }
                            }
                            Button(
                                onClick = { resolve(ConflictDecision.Revise) },
                                enabled = enabled && revisionValid,
                            ) {
                                Text(stringResource(R.string.conflict_revise))
                            }
                        }
                    }
                }
                if (reviewed && save.isDelete) {
                    Button(onClick = { resolve(ConflictDecision.KeepServer) }, enabled = enabled && server != null) {
                        Text(stringResource(R.string.conflict_keep_note))
                    }
                } else if (reviewed) {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            stringResource(R.string.conflict_copy_detail),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        OutlinedButton(onClick = { resolve(ConflictDecision.Copy) }, enabled = enabled) {
                            Text(stringResource(R.string.conflict_copy))
                        }
                        TextButton(
                            onClick = { confirmDiscard = true },
                            enabled = enabled,
                            colors = ButtonDefaults.textButtonColors(
                                contentColor = MaterialTheme.colorScheme.error,
                            ),
                        ) {
                            Text(stringResource(R.string.conflict_keep))
                        }
                    }
                }
                state.syncError?.let { ErrorText(it, state.syncFailure) }
            }
        }
        if (confirmDiscard) {
            AlertDialog(
                onDismissRequest = { confirmDiscard = false },
                title = { Text(stringResource(R.string.offline_discard_pending_question)) },
                text = { Text(stringResource(R.string.offline_discard_pending_confirmation, save.draft.title)) },
                confirmButton = {
                    TextButton(
                        enabled = enabled,
                        onClick = {
                            confirmDiscard = false
                            resolve(ConflictDecision.KeepServer)
                        },
                        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
                    ) { Text(stringResource(R.string.conflict_keep)) }
                },
                dismissButton = {
                    TextButton(onClick = { confirmDiscard = false }) { Text(stringResource(R.string.cancel)) }
                },
            )
        }
    }
}

/** Explains that the backend kept a note whose queued delete conflicts with a change made on another device. */
@Composable
private fun DeleteConflictSummary(title: String) {
    OutlinedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
                stringResource(R.string.pending_delete_title, title),
                modifier = Modifier.semantics { heading() },
                style = MaterialTheme.typography.titleMedium,
            )
            Text(stringResource(R.string.conflict_delete_explanation))
        }
    }
}

/** What a queued clip change does, with a player for a new recording. */
@Composable
private fun QueuedAudioChange(change: EntryAudioEdit, isEdit: Boolean) {
    when (change) {
        EntryAudioEdit.Keep -> Text(
            stringResource(if (isEdit) R.string.audio_will_keep else R.string.conflict_no_audio),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )

        EntryAudioEdit.Remove -> Text(stringResource(R.string.audio_will_remove))

        is EntryAudioEdit.Replace -> {
            Text(stringResource(R.string.conflict_new_audio))
            val check = remember(change) { inspectEntryAudio(change.clip) }
            if (check is EntryAudioCheck.Valid) EntryAudioPlayer(check.durationMs, { change.clip })
        }
    }
}

/** What a queued photo change does: how many saved photos it keeps, and thumbnails of the photos it adds. */
@Composable
private fun QueuedPhotoChange(change: EntryPhotoEdit.Change) {
    Text(stringResource(R.string.conflict_photo_change, change.keepPhotoIds.size, change.add.size))
    if (change.add.isNotEmpty()) {
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            change.add.forEachIndexed { index, jpeg ->
                val position = index + 1
                PhotoThumbnail(
                    position = position,
                    load = { jpeg },
                    description = stringResource(R.string.new_photo_number, position),
                )
            }
        }
    }
}
