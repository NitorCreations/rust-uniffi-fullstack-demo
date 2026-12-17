package dev.fieldlog.app

import android.content.Intent
import android.net.Uri
import android.os.SystemClock
import android.provider.Settings
import android.text.format.DateFormat
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DatePicker
import androidx.compose.material3.DatePickerDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.InputChip
import androidx.compose.material3.InputChipDefaults
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SuggestionChip
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TimePicker
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.rememberDatePickerState
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import uniffi.fieldlog_core.DraftIssue
import uniffi.fieldlog_core.EntryTextLimits
import uniffi.fieldlog_core.displayTime
import uniffi.fieldlog_core.entryTextLength
import uniffi.fieldlog_core.entryTextLimits
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.ZoneOffset
import java.time.temporal.ChronoUnit

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EntryEditorDialog(
    editor: EditorUiState,
    originalLoadError: Int?,
    onRetryOriginal: (() -> Unit)?,
    onDismiss: () -> Unit,
    onDiscardDraft: (() -> Unit)?,
    canSubmit: Boolean,
    onTitleChange: (String) -> Unit,
    onNoteChange: (String) -> Unit,
    onObservedAtChange: (Instant?) -> Unit,
    onLocationIntentChange: (Boolean) -> Unit,
    onSavedLocationIntentChange: (remove: Boolean) -> Unit,
    onRequestLocation: () -> Unit,
    onCancelLocation: () -> Unit,
    tagActions: EditorTagActions,
    photoActions: EditorPhotoActions,
    audioActions: EditorAudioActions,
    onSave: () -> Unit,
) {
    var confirmDiscard by rememberSaveable(editor.id) { mutableStateOf(false) }
    var confirmCloseAttachments by rememberSaveable(editor.id) { mutableStateOf(false) }
    val limits = remember { entryTextLimits() }
    val noteFocusRequester = remember { FocusRequester() }
    val hasUnsavedAttachments = editor.newPhotos.isNotEmpty() || editor.location is EditorLocation.Attached ||
        editor.observedAt != null || editor.newAudio != null
    val requestDismiss = {
        if (!editor.isSaving) {
            if (onDiscardDraft != null && hasUnsavedAttachments) {
                confirmCloseAttachments = true
            } else {
                onDismiss()
            }
        }
    }
    val titleIssue = editor.issues.firstOrNull {
        it == DraftIssue.TITLE_TOO_LONG ||
            it == DraftIssue.INVALID_CHARACTERS ||
            (it == DraftIssue.EMPTY_TITLE && editor.title.isNotEmpty())
    }
    val noteIssue = editor.issues.firstOrNull {
        it == DraftIssue.NOTE_TOO_LONG || it == DraftIssue.INVALID_CHARACTERS
    }
    val locationIssue = editor.issues.firstOrNull {
        it == DraftIssue.INVALID_LATITUDE ||
            it == DraftIssue.INVALID_LONGITUDE
    }
    val titleChars = entryTextLength(editor.title).toInt()
    val noteChars = entryTextLength(editor.note).toInt()
    val scrollBehavior = TopAppBarDefaults.pinnedScrollBehavior()

    AdaptiveDialog(onDismissRequest = requestDismiss, dismissOnBackPress = !editor.isSaving) {
        Scaffold(
            modifier = Modifier.fillMaxSize().nestedScroll(scrollBehavior.nestedScrollConnection),
            contentWindowInsets = WindowInsets.safeDrawing,
            topBar = {
                TopAppBar(
                    scrollBehavior = scrollBehavior,
                    title = { Text(stringResource(if (editor.isEditing) R.string.edit_entry else R.string.new_entry)) },
                    navigationIcon = {
                        IconButton(onClick = requestDismiss, enabled = !editor.isSaving) {
                            Icon(
                                Icons.Default.Close,
                                contentDescription = stringResource(
                                    if (onDiscardDraft != null) R.string.offline_close_draft else R.string.cancel,
                                ),
                            )
                        }
                    },
                    actions = {
                        TextButton(onClick = onSave, enabled = editor.canSave && canSubmit) {
                            Text(stringResource(if (editor.isSaving) R.string.saving else R.string.save))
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
                OutlinedTextField(
                    value = editor.title,
                    onValueChange = onTitleChange,
                    label = { Text(stringResource(R.string.entry_title)) },
                    isError = titleIssue != null,
                    supportingText = {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                            if (titleIssue != null) {
                                ErrorText(draftIssueText(titleIssue, limits))
                            } else {
                                Text("")
                            }
                            Text(
                                stringResource(R.string.character_count, titleChars, limits.maxTitleChars.toInt()),
                                color = if (titleChars > limits.maxTitleChars.toInt()) {
                                    MaterialTheme.colorScheme.error
                                } else {
                                    MaterialTheme.colorScheme.onSurfaceVariant
                                },
                            )
                        }
                    },
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.Sentences,
                        imeAction = ImeAction.Next,
                    ),
                    keyboardActions = KeyboardActions(onNext = { noteFocusRequester.requestFocus() }),
                    modifier = Modifier.fillMaxWidth(),
                    enabled = !editor.isSaving,
                    singleLine = true,
                )
                OutlinedTextField(
                    value = editor.note,
                    onValueChange = onNoteChange,
                    label = { Text(stringResource(R.string.entry_note_optional)) },
                    isError = noteIssue != null,
                    supportingText = {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                            if (noteIssue != null) {
                                ErrorText(draftIssueText(noteIssue, limits))
                            } else {
                                Text("")
                            }
                            Text(
                                stringResource(R.string.character_count, noteChars, limits.maxNoteChars.toInt()),
                                color = if (noteChars > limits.maxNoteChars.toInt()) {
                                    MaterialTheme.colorScheme.error
                                } else {
                                    MaterialTheme.colorScheme.onSurfaceVariant
                                },
                            )
                        }
                    },
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                    modifier = Modifier.fillMaxWidth().focusRequester(noteFocusRequester),
                    enabled = !editor.isSaving,
                    minLines = 4,
                    maxLines = 10,
                )
                if (!editor.needsOriginalEntry) {
                    ObservedTimeControls(editor, limits, onObservedAtChange)
                    TagControls(editor, limits, tagActions)
                }
                HorizontalDivider()
                when {
                    editor.needsOriginalEntry -> {
                        if (originalLoadError == null) {
                            LinearProgressIndicator(Modifier.fillMaxWidth())
                            Text(stringResource(R.string.edit_entry_loading))
                        } else {
                            ErrorText(originalLoadError)
                            onRetryOriginal?.let { retry ->
                                TextButton(onClick = retry) { Text(stringResource(R.string.retry)) }
                            }
                        }
                    }

                    editor.isEditing -> {
                        SavedLocationControls(editor, onSavedLocationIntentChange)
                        LocationControls(editor.location, editor.isSaving, onRequestLocation, onCancelLocation)
                    }

                    else -> {
                        LabeledSwitch(
                            R.string.location_for_entry,
                            editor.wantsLocation,
                            !editor.isSaving,
                            onLocationIntentChange,
                        )
                        if (editor.wantsLocation) {
                            LocationControls(editor.location, editor.isSaving, onRequestLocation, onCancelLocation)
                        }
                    }
                }
                locationIssue?.let { ErrorText(draftIssueText(it, limits)) }
                if (!editor.needsOriginalEntry) {
                    HorizontalDivider()
                    PhotoControls(editor, photoActions)
                    HorizontalDivider()
                    AudioControls(editor, audioActions)
                }
                if (onDiscardDraft != null) {
                    HorizontalDivider()
                    Text(
                        stringResource(R.string.offline_draft_help),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    TextButton(
                        onClick = { confirmDiscard = true },
                        enabled = !editor.isSaving,
                        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
                    ) {
                        Text(stringResource(R.string.offline_discard_draft))
                    }
                }
                if (editor.isSaving) LinearProgressIndicator(Modifier.fillMaxWidth())
                editor.draftError?.let { ErrorText(it) }
                editor.saveError?.let { ErrorText(it, editor.saveFailure) }
            }
        }
    }
    if (confirmCloseAttachments) {
        AlertDialog(
            onDismissRequest = { confirmCloseAttachments = false },
            title = { Text(stringResource(R.string.unsaved_attachments_title)) },
            text = { Text(stringResource(R.string.unsaved_attachments_message)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmCloseAttachments = false
                    onDismiss()
                }) { Text(stringResource(R.string.close_anyway)) }
            },
            dismissButton = {
                TextButton(onClick = { confirmCloseAttachments = false }) {
                    Text(stringResource(R.string.keep_editing))
                }
            },
        )
    }
    if (confirmDiscard && onDiscardDraft != null) {
        AlertDialog(
            onDismissRequest = { confirmDiscard = false },
            title = { Text(stringResource(R.string.offline_discard_draft_question)) },
            text = { Text(stringResource(R.string.offline_discard_draft_confirmation)) },
            confirmButton = {
                TextButton(
                    enabled = !editor.isSaving,
                    onClick = {
                        confirmDiscard = false
                        onDiscardDraft()
                    },
                    colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
                ) { Text(stringResource(R.string.offline_discard_draft)) }
            },
            dismissButton = {
                TextButton(onClick = { confirmDiscard = false }) { Text(stringResource(R.string.cancel)) }
            },
        )
    }
}

/**
 * The note's observation time, changed with a date picker followed by a time picker.
 * Until the author picks a time, a new note shows the time the editor opened and an edit shows the note's display time.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ObservedTimeControls(editor: EditorUiState, limits: EntryTextLimits, onChange: (Instant?) -> Unit) {
    val context = LocalContext.current
    val zone = ZoneId.systemDefault()
    val openedAt = rememberSaveable(editor.id) { System.currentTimeMillis() }
    val savedTime = editor.originalEntry?.let { displayTime(it) }
    val shown = editor.observedAt ?: savedTime ?: Instant.ofEpochMilli(openedAt)
    var pickingDate by rememberSaveable(editor.id) { mutableStateOf(false) }
    // A picked date waits here, in UTC milliseconds as the date picker reports it, while the time picker is open.
    var pickedDate by rememberSaveable(editor.id) { mutableStateOf<Long?>(null) }
    val issue = editor.issues.firstOrNull { it == DraftIssue.INVALID_OBSERVED_AT }
    Text(
        stringResource(R.string.observed_time),
        Modifier.semantics { heading() },
        style = MaterialTheme.typography.titleSmall,
    )
    Text(formattedDateTime(shown), Modifier.semantics { liveRegion = LiveRegionMode.Polite })
    FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        TextButton(onClick = { pickingDate = true }, enabled = !editor.isSaving) {
            Text(stringResource(R.string.change_observed_time))
        }
        if (editor.observedAt != null) {
            TextButton(onClick = { onChange(null) }, enabled = !editor.isSaving) {
                Text(
                    stringResource(
                        if (editor.isEditing) R.string.keep_saved_observed_time else R.string.use_current_time,
                    ),
                )
            }
        }
    }
    issue?.let { ErrorText(draftIssueText(it, limits)) }
    if (pickingDate) {
        val dateState = rememberDatePickerState(
            initialSelectedDateMillis = pickerDateMillis(shown, zone),
            yearRange = FIRST_OBSERVATION_YEAR..LocalDate.now(zone).year,
        )
        DatePickerDialog(
            onDismissRequest = { pickingDate = false },
            confirmButton = {
                TextButton(
                    onClick = {
                        pickingDate = false
                        pickedDate = dateState.selectedDateMillis
                    },
                    enabled = dateState.selectedDateMillis != null,
                ) { Text(stringResource(R.string.next)) }
            },
            dismissButton = {
                TextButton(onClick = { pickingDate = false }) { Text(stringResource(R.string.cancel)) }
            },
        ) {
            DatePicker(dateState)
        }
    }
    pickedDate?.let { dateMillis ->
        val local = shown.atZone(zone)
        val timeState = rememberTimePickerState(local.hour, local.minute, DateFormat.is24HourFormat(context))
        AlertDialog(
            onDismissRequest = { pickedDate = null },
            title = { Text(stringResource(R.string.select_observed_time)) },
            text = { TimePicker(timeState) },
            confirmButton = {
                TextButton(onClick = {
                    pickedDate = null
                    onChange(pickedObservedAt(dateMillis, timeState.hour, timeState.minute, zone, savedTime))
                }) { Text(stringResource(R.string.done)) }
            },
            dismissButton = {
                TextButton(onClick = { pickedDate = null }) { Text(stringResource(R.string.cancel)) }
            },
        )
    }
}

/** The earliest year the date picker offers, matching the core's oldest accepted observation time. */
private const val FIRST_OBSERVATION_YEAR = 1900

/** The date picker's selection for [instant]: midnight UTC of the local date in [zone]. */
internal fun pickerDateMillis(instant: Instant, zone: ZoneId): Long =
    instant.atZone(zone).toLocalDate().atStartOfDay(ZoneOffset.UTC).toInstant().toEpochMilli()

/**
 * The observation time from a date picker selection in UTC milliseconds and a local [hour] and [minute] in [zone].
 * Returns null when the pick is the minute of [savedTime], so an edit that picks the same time keeps the stored one.
 */
internal fun pickedObservedAt(dateMillis: Long, hour: Int, minute: Int, zone: ZoneId, savedTime: Instant?): Instant? {
    val date = Instant.ofEpochMilli(dateMillis).atZone(ZoneOffset.UTC).toLocalDate()
    val picked = date.atTime(hour, minute).atZone(zone).toInstant()
    return picked.takeUnless { savedTime?.truncatedTo(ChronoUnit.MINUTES) == it }
}

/** The editor's tag callbacks, and the tags the loaded notes already use, most used first. */
internal class EditorTagActions(
    val tagsInUse: List<String>,
    val onInputChange: (String) -> Unit,
    val onCommit: () -> Unit,
    val onAdd: (tag: String) -> Unit,
    val onRemove: (tag: String) -> Unit,
)

/** The most suggestions the tag field offers at once. */
private const val MAX_TAG_SUGGESTIONS = 8

/**
 * The note's tags as removable chips, a field that adds a tag on the keyboard's done action or a comma,
 * and suggestions from the tags the loaded notes use.
 */
@Composable
private fun TagControls(editor: EditorUiState, limits: EntryTextLimits, actions: EditorTagActions) {
    val maxTags = limits.maxTags.toInt()
    val isFull = editor.tags.size >= maxTags
    val enabled = !editor.isSaving
    val issue = editor.tagIssue ?: editor.issues.firstOrNull {
        it == DraftIssue.INVALID_TAG || it == DraftIssue.TOO_MANY_TAGS
    }
    val suggestions = remember(actions.tagsInUse, editor.tags, editor.tagInput) {
        tagSuggestions(actions.tagsInUse, editor.tags, editor.tagInput, MAX_TAG_SUGGESTIONS)
    }
    Text(
        stringResource(R.string.tags_optional),
        Modifier.semantics { heading() },
        style = MaterialTheme.typography.titleSmall,
    )
    if (editor.tags.isNotEmpty()) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            editor.tags.forEach { tag ->
                key(tag) {
                    InputChip(
                        selected = false,
                        onClick = { actions.onRemove(tag) },
                        label = { Text(tag) },
                        enabled = enabled,
                        trailingIcon = {
                            Icon(
                                Icons.Default.Close,
                                contentDescription = stringResource(R.string.remove_tag, tag),
                                modifier = Modifier.size(InputChipDefaults.IconSize),
                            )
                        },
                    )
                }
            }
        }
    }
    OutlinedTextField(
        value = editor.tagInput,
        onValueChange = actions.onInputChange,
        label = { Text(stringResource(R.string.add_tag)) },
        isError = issue != null,
        supportingText = {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                Box(Modifier.weight(1f).padding(end = 8.dp)) {
                    if (issue != null) {
                        ErrorText(draftIssueText(issue, limits))
                    } else {
                        Text(stringResource(R.string.add_tag_help))
                    }
                }
                Text(
                    pluralStringResource(R.plurals.tag_count, maxTags, editor.tags.size, maxTags),
                    color = if (editor.tags.size > maxTags) {
                        MaterialTheme.colorScheme.error
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
                )
            }
        },
        keyboardOptions = KeyboardOptions(
            capitalization = KeyboardCapitalization.None,
            autoCorrectEnabled = false,
            imeAction = ImeAction.Done,
        ),
        keyboardActions = KeyboardActions(onDone = { actions.onCommit() }),
        modifier = Modifier.fillMaxWidth(),
        enabled = enabled && (!isFull || editor.tagInput.isNotEmpty()),
        singleLine = true,
    )
    if (!isFull && suggestions.isNotEmpty()) {
        Text(
            stringResource(R.string.suggested_tags),
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            suggestions.forEach { tag ->
                key(tag) {
                    val addLabel = stringResource(R.string.add_suggested_tag, tag)
                    SuggestionChip(
                        onClick = { actions.onAdd(tag) },
                        label = { Text(tag) },
                        enabled = enabled,
                        modifier = Modifier.semantics { contentDescription = addLabel },
                    )
                }
            }
        }
    }
}

/**
 * Tags from [tagsInUse] that the note does not have yet, keeping their most used first order.
 * While the author types, only tags that start with the typed text remain, ignoring case and surrounding spaces.
 */
internal fun tagSuggestions(tagsInUse: List<String>, tags: List<String>, input: String, limit: Int): List<String> {
    val typed = input.trim().lowercase()
    return tagsInUse.asSequence()
        .filter { it !in tags && it.startsWith(typed) }
        .take(limit)
        .toList()
}

/** The editor's photo callbacks, and how many photos the note holds at most. */
internal class EditorPhotoActions(
    val maxPhotos: Int,
    val canRestoreSavedPhotos: Boolean,
    val onPick: () -> Unit,
    val onCapture: () -> Unit,
    val onCancel: () -> Unit,
    val onRemoveSaved: (photoId: String) -> Unit,
    val onRemoveNew: (index: Int) -> Unit,
    val onRestoreSaved: () -> Unit,
    val loadSaved: suspend (photoId: String) -> ByteArray,
)

@Composable
private fun PhotoControls(editor: EditorUiState, actions: EditorPhotoActions) {
    val kept = editor.keptSavedPhotos
    val removedCount = editor.originalEntry?.photos.orEmpty().size - kept.size
    val openSlots = openPhotoSlots(editor, actions.maxPhotos)
    val enabled = !editor.isSaving && editor.photoAcquisition == PhotoAcquisition.Idle
    var showSaved by rememberSaveable(editor.id) { mutableStateOf(false) }
    Text(
        stringResource(R.string.photos_optional),
        Modifier.semantics {
            heading()
        },
        style = MaterialTheme.typography.titleSmall,
    )
    Text(
        pluralStringResource(R.plurals.photo_count, actions.maxPhotos, editor.photoCount, actions.maxPhotos),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    Column(Modifier.semantics { liveRegion = LiveRegionMode.Polite }) {
        if (removedCount > 0) {
            Text(pluralStringResource(R.plurals.edit_photos_will_remove, removedCount, removedCount))
        }
        if (editor.newPhotos.isNotEmpty()) {
            Text(pluralStringResource(R.plurals.photos_attached, editor.newPhotos.size, editor.newPhotos.size))
        }
    }
    if (kept.isNotEmpty() && !showSaved) {
        TextButton(onClick = { showSaved = true }) { Text(stringResource(R.string.show_saved_photos)) }
    }
    if (editor.photoCount > 0) {
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            kept.forEachIndexed { index, photo ->
                val position = index + 1
                key(photo.id) {
                    PhotoThumbnail(
                        position = position,
                        load = if (showSaved) {
                            { actions.loadSaved(photo.id) }
                        } else {
                            null
                        },
                        description = stringResource(R.string.saved_photo_number, position),
                        onRemove = { actions.onRemoveSaved(photo.id) },
                        removeDescription = stringResource(R.string.remove_photo_number, position),
                        enabled = enabled,
                    )
                }
            }
            editor.newPhotos.forEachIndexed { index, jpeg ->
                val position = kept.size + index + 1
                key(jpeg) {
                    PhotoThumbnail(
                        position = position,
                        load = { jpeg.bytes },
                        description = stringResource(R.string.new_photo_number, position),
                        onRemove = { actions.onRemoveNew(index) },
                        removeDescription = stringResource(R.string.remove_photo_number, position),
                        enabled = enabled,
                    )
                }
            }
        }
    }
    if (editor.photoAcquisition == PhotoAcquisition.Processing) {
        Text(stringResource(R.string.photo_processing), Modifier.semantics { liveRegion = LiveRegionMode.Polite })
        LinearProgressIndicator(Modifier.fillMaxWidth())
        TextButton(onClick = actions.onCancel, enabled = !editor.isSaving) { Text(stringResource(R.string.cancel)) }
    }
    editor.photoError?.let { ErrorText(it) }
    if (openSlots == 0) {
        Text(
            pluralStringResource(R.plurals.photo_limit_hint, actions.maxPhotos, actions.maxPhotos),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        if (openSlots > 0) {
            TextButton(onClick = actions.onPick, enabled = enabled) { Text(stringResource(R.string.choose_photos)) }
            TextButton(onClick = actions.onCapture, enabled = enabled) { Text(stringResource(R.string.take_photo)) }
        }
        if (editor.keepPhotoIds != null && removedCount > 0) {
            TextButton(onClick = actions.onRestoreSaved, enabled = enabled && actions.canRestoreSavedPhotos) {
                Text(stringResource(R.string.restore_saved_photos))
            }
        }
    }
}

/** Records, plays, removes, or restores the note's clip. */
internal class EditorAudioActions(
    val maxSeconds: Int,
    val onRecord: () -> Unit,
    val onStop: () -> Unit,
    val onCancel: () -> Unit,
    val onRemove: () -> Unit,
    val onRestoreSaved: () -> Unit,
    val loadSaved: suspend (audioId: String) -> ByteArray,
)

@Composable
private fun AudioControls(editor: EditorUiState, actions: EditorAudioActions) {
    val saved = editor.keptSavedAudio
    val recorded = editor.newAudio
    val idle = !editor.isSaving && editor.recording == AudioRecording.Idle
    Text(
        stringResource(R.string.audio_optional),
        Modifier.semantics {
            heading()
        },
        style = MaterialTheme.typography.titleSmall,
    )
    if (recorded != null) {
        key(recorded) { EntryAudioPlayer(recorded.durationMs, { recorded.clip }) }
    } else if (saved != null) {
        key(saved.id) { EntryAudioPlayer(saved.durationMs, { actions.loadSaved(saved.id) }) }
    }
    if (editor.originalEntry?.audio != null && saved == null) {
        Text(
            stringResource(if (recorded != null) R.string.audio_will_replace else R.string.audio_will_remove),
            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        )
    }
    when (val recording = editor.recording) {
        AudioRecording.RequestingPermission -> Text(stringResource(R.string.audio_permission_waiting))

        is AudioRecording.Recording -> {
            var now by remember(recording) { mutableLongStateOf(SystemClock.elapsedRealtime()) }
            LaunchedEffect(recording) {
                while (true) {
                    now = SystemClock.elapsedRealtime()
                    delay(RECORDING_TICK_MS)
                }
            }
            val elapsed = (now - recording.startedAtMillis).coerceAtLeast(0).toUInt()
            Text(
                stringResource(
                    R.string.audio_recording,
                    formatAudioDuration(elapsed),
                    formatAudioDuration((actions.maxSeconds * RECORDING_MS_PER_SECOND).toUInt()),
                ),
                color = MaterialTheme.colorScheme.error,
            )
            FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                TextButton(onClick = actions.onStop) {
                    Icon(painterResource(R.drawable.ic_audio_stop), null)
                    Text(stringResource(R.string.audio_stop))
                }
                TextButton(onClick = actions.onCancel) { Text(stringResource(R.string.cancel)) }
            }
        }

        AudioRecording.Idle -> FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            TextButton(onClick = actions.onRecord, enabled = idle) {
                Icon(painterResource(R.drawable.ic_audio_mic), null)
                Text(
                    stringResource(
                        if (recorded != null || saved != null) R.string.audio_record_again else R.string.audio_record,
                    ),
                )
            }
            if (recorded != null || saved != null) {
                TextButton(onClick = actions.onRemove, enabled = idle) { Text(stringResource(R.string.audio_remove)) }
            }
            if (editor.originalEntry?.audio != null && saved == null) {
                TextButton(onClick = actions.onRestoreSaved, enabled = idle) {
                    Text(stringResource(R.string.audio_restore_saved))
                }
            }
        }
    }
    editor.audioError?.let { ErrorText(it) }
    Text(
        stringResource(R.string.audio_hint, actions.maxSeconds),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

@Composable
private fun SavedLocationControls(editor: EditorUiState, onIntentChange: (remove: Boolean) -> Unit) {
    val hasSavedLocation = editor.originalEntry?.location != null
    val hasReplacement = editor.location is EditorLocation.Attached
    if (hasSavedLocation) {
        val status = when {
            hasReplacement -> R.string.edit_location_will_replace
            editor.removeSavedLocation -> R.string.edit_location_will_remove
            else -> R.string.edit_location_will_keep
        }
        Text(stringResource(status), modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
        if (!hasReplacement && !editor.removeSavedLocation) {
            editor.originalEntry.location?.let { SavedCoordinates(it) }
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            if (hasReplacement || editor.removeSavedLocation) {
                TextButton(onClick = { onIntentChange(false) }, enabled = !editor.isSaving) {
                    Text(stringResource(R.string.keep_saved_location))
                }
            }
            if (hasReplacement || !editor.removeSavedLocation) {
                TextButton(onClick = { onIntentChange(true) }, enabled = !editor.isSaving) {
                    Text(stringResource(R.string.remove_location))
                }
            }
        }
    } else if (hasReplacement) {
        TextButton(onClick = { onIntentChange(true) }, enabled = !editor.isSaving) {
            Text(stringResource(R.string.remove_location))
        }
    }
}

@Composable
private fun LocationControls(
    location: EditorLocation,
    isSaving: Boolean,
    onRequestLocation: () -> Unit,
    onCancelLocation: () -> Unit,
) {
    val context = LocalContext.current
    Text(
        stringResource(R.string.location_editor_help),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    locationLabel(location)?.let {
        Text(stringResource(it), modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
    }
    if (location is EditorLocation.Attached) {
        SavedCoordinates(location.fix)
    }
    if (location == EditorLocation.Capturing) {
        LinearProgressIndicator(Modifier.fillMaxWidth())
        TextButton(onClick = onCancelLocation, enabled = !isSaving) { Text(stringResource(R.string.cancel)) }
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        if (location != EditorLocation.RequestingPermission && location != EditorLocation.Capturing) {
            TextButton(onClick = onRequestLocation, enabled = !isSaving) {
                Text(
                    stringResource(
                        if (location is EditorLocation.Attached) R.string.recapture_location else R.string.get_location,
                    ),
                )
            }
        }
        if (location == EditorLocation.Denied) {
            TextButton(
                onClick = {
                    val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
                        data = Uri.fromParts("package", context.packageName, null)
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    runCatching { context.startActivity(intent) }
                },
                enabled = !isSaving,
            ) {
                Text(stringResource(R.string.open_app_settings))
            }
        }
    }
}

/** The localized explanation of [issue], with the tag limits from [limits] where the message names them. */
@Composable
private fun draftIssueText(issue: DraftIssue, limits: EntryTextLimits): String = when (issue) {
    DraftIssue.EMPTY_TITLE -> stringResource(R.string.draft_empty_title)

    DraftIssue.TITLE_TOO_LONG -> stringResource(R.string.draft_title_too_long)

    DraftIssue.NOTE_TOO_LONG -> stringResource(R.string.draft_note_too_long)

    DraftIssue.INVALID_LATITUDE, DraftIssue.INVALID_LONGITUDE -> stringResource(R.string.draft_invalid_location)

    DraftIssue.INVALID_CHARACTERS -> stringResource(R.string.draft_invalid_characters)

    DraftIssue.INVALID_OBSERVED_AT -> stringResource(R.string.draft_invalid_observed_at)

    DraftIssue.INVALID_PHOTO_LIST -> stringResource(R.string.draft_invalid_photo_list)

    DraftIssue.INVALID_TAG -> pluralStringResource(
        R.plurals.draft_invalid_tag,
        limits.maxTagChars.toInt(),
        limits.maxTagChars.toInt(),
    )

    DraftIssue.TOO_MANY_TAGS -> pluralStringResource(
        R.plurals.draft_too_many_tags,
        limits.maxTags.toInt(),
        limits.maxTags.toInt(),
    )
}

/** The status line for the editor's location, which says when an attached fix is only approximate. */
internal fun locationLabel(location: EditorLocation): Int? = when (location) {
    EditorLocation.Idle -> null

    EditorLocation.RequestingPermission -> R.string.location_requesting_permission

    EditorLocation.Capturing -> R.string.location_capturing

    EditorLocation.Denied -> R.string.location_denied

    EditorLocation.Disabled -> R.string.location_disabled

    EditorLocation.Unavailable -> R.string.location_unavailable

    EditorLocation.TimedOut -> R.string.location_timeout

    is EditorLocation.Attached ->
        if (location.isApproximate) R.string.location_attached_approximate else R.string.location_attached
}

private const val RECORDING_TICK_MS = 500L
private const val RECORDING_MS_PER_SECOND = 1000
