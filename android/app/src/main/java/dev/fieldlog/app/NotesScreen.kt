@file:OptIn(ExperimentalMaterial3AdaptiveApi::class)

package dev.fieldlog.app

import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.VerticalDivider
import androidx.compose.material3.adaptive.ExperimentalMaterial3AdaptiveApi
import androidx.compose.material3.adaptive.layout.ListDetailPaneScaffoldRole
import androidx.compose.material3.adaptive.navigation.BackNavigationBehavior
import androidx.compose.material3.adaptive.navigation.rememberListDetailPaneScaffoldNavigator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.launch
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.allTags
import java.util.Date

/** Width of the selected note's pane beside the map at expanded widths. */
private val MapDetailPaneWidth = 400.dp

/**
 * The notebook's Notes and Map destinations with their shared editor, review, and confirmation dialogs.
 * The layout adapts to the window: one pane with a bottom bar on phones,
 * and a navigation rail with list-detail and map side panes on tablets and unfolded foldables.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun NotesScreen(
    model: FieldlogViewModel,
    state: FieldlogUiState,
    onOpenSettings: () -> Unit,
    onSignIn: () -> Unit,
) {
    var destination by rememberSaveable { mutableStateOf(NotesDestination.Notes) }
    // A new backend or account starts with a fresh pane history.
    val listNavigator = key(state.backendOverride, state.accountScope) {
        rememberListDetailPaneScaffoldNavigator<String>()
    }
    var mapSelectedId by rememberSaveable(state.backendOverride, state.accountScope) { mutableStateOf<String?>(null) }
    var confirmDeleteId by rememberSaveable(state.backendOverride, state.accountScope) { mutableStateOf<String?>(null) }
    var confirmDiscardId by rememberSaveable(state.backendOverride, state.accountScope) {
        mutableStateOf<String?>(null)
    }
    val scope = rememberCoroutineScope()
    val expanded = isExpandedWidth()
    val noteDetail = listNavigator.currentDestination
        ?.takeIf { it.pane == ListDetailPaneScaffoldRole.Detail }
        ?.contentKey
        ?.let(NoteDetail::decode)
    val mapSelected = state.entries.find { it.id == mapSelectedId }
    val confirmDelete = state.entries.find { it.id == confirmDeleteId }
    val pendingHead = state.pending.firstOrNull { it.requestId !in state.conflicts }
    val confirmDiscard = pendingHead?.takeIf { it.requestId == confirmDiscardId }
    LaunchedEffect(pendingHead?.requestId) {
        if (confirmDiscard == null) confirmDiscardId = null
    }

    val detailMissing = when (noteDetail) {
        is NoteDetail.Entry -> state.hasLoadedEntries && state.entries.none { it.id == noteDetail.id }
        is NoteDetail.Review -> state.pending.none { it.requestId == noteDetail.requestId }
        null -> false
    }
    LaunchedEffect(detailMissing, noteDetail) {
        if (detailMissing) listNavigator.navigateBack(BackNavigationBehavior.PopUntilContentChange)
    }
    LaunchedEffect(state.hasLoadedEntries, mapSelected, confirmDelete) {
        if (state.hasLoadedEntries) {
            if (mapSelected == null) mapSelectedId = null
            if (confirmDelete == null) confirmDeleteId = null
        }
    }
    val showingMap = destination == NotesDestination.Map
    BackHandler(enabled = showingMap && mapSelected != null) { mapSelectedId = null }
    val detailCoversWindow = if (showingMap) {
        mapSelected != null && !expanded
    } else {
        noteDetail != null && listNavigator.isDetailAlone()
    }
    val openEntry: (String) -> Unit = { id ->
        scope.launch { listNavigator.navigateTo(ListDetailPaneScaffoldRole.Detail, NoteDetail.Entry(id).encode()) }
    }
    val openReview: (String) -> Unit = { requestId ->
        destination = NotesDestination.Notes
        scope.launch {
            listNavigator.navigateTo(ListDetailPaneScaffoldRole.Detail, NoteDetail.Review(requestId).encode())
        }
    }
    val closeNoteDetail: () -> Unit = {
        scope.launch { listNavigator.navigateBack(BackNavigationBehavior.PopUntilContentChange) }
    }
    val requestDelete: (String) -> Unit = { id ->
        model.clearDeleteError()
        confirmDeleteId = id
    }

    val snackbarHost = remember { SnackbarHostState() }
    val movedMessage = if (state.movedNotes > 0) {
        pluralStringResource(R.plurals.moved_notes, state.movedNotes, state.movedNotes)
    } else {
        null
    }
    LaunchedEffect(movedMessage) {
        if (movedMessage != null) {
            snackbarHost.showSnackbar(movedMessage)
            model.clearMovedNotes()
        }
    }
    val undoDeletion = state.undoDeletion
    val deletedText = undoDeletion?.let { stringResource(R.string.entry_deleted_undo_message, it.title) }
    val undoLabel = stringResource(R.string.undo_delete)
    LaunchedEffect(undoDeletion) {
        if (deletedText != null) {
            val result =
                snackbarHost.showSnackbar(deletedText, actionLabel = undoLabel, duration = SnackbarDuration.Long)
            if (result == SnackbarResult.ActionPerformed) model.undoDelete() else model.clearUndoDeletion()
        }
    }
    val statusText = state.statusMessage?.let { stringResource(it) }
    LaunchedEffect(statusText) {
        if (statusText != null) {
            snackbarHost.showSnackbar(statusText)
            model.clearStatusMessage()
        }
    }

    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val openPhotoSlots = state.editor?.let { openPhotoSlots(it, model.maxPhotos) } ?: 0
    val photoActions = rememberPhotoActions(model, openPhotoSlots)
    val audioActions = rememberAudioActions(model)
    val connectivity = remember(context, model) {
        NetworkConnectivityObserver(context) { model.onConnectivityRestored() }
    }
    LifecycleStartEffect(model, connectivity) {
        model.setForeground(true)
        connectivity.start()
        onStopOrDispose {
            connectivity.stop()
            model.setForeground(false)
            model.stopLocationCapture()
        }
    }
    var pendingPermissionEditorId by rememberSaveable { mutableStateOf<String?>(null) }
    val permissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { grants ->
        val granted = grants.values.any { it }
        val editorId = pendingPermissionEditorId
        pendingPermissionEditorId = null
        if (editorId != null) {
            model.finishLocationPermission(editorId, granted, lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))
        }
    }

    val exportMessages = mapOf(
        R.string.export_failed to stringResource(R.string.export_failed),
        R.string.export_share_unavailable to stringResource(R.string.export_share_unavailable),
    )
    val scrollBehavior = TopAppBarDefaults.pinnedScrollBehavior()
    val haptics = LocalHapticFeedback.current
    NotesNavigationSuite(destination, { destination = it }, showNavigation = !detailCoversWindow) {
        Scaffold(
            modifier = Modifier.nestedScroll(scrollBehavior.nestedScrollConnection),
            contentWindowInsets = WindowInsets.safeDrawing,
            topBar = {
                if (!detailCoversWindow) {
                    TopAppBar(
                        scrollBehavior = scrollBehavior,
                        title = {
                            Text(stringResource(R.string.app_name), maxLines = 1, overflow = TextOverflow.Ellipsis)
                        },
                        actions = {
                            ExportMenu(enabled = state.entries.isNotEmpty()) { format ->
                                scope.launch {
                                    shareNoteExport(context, state.entries, format)?.let { error ->
                                        snackbarHost.showSnackbar(exportMessages.getValue(error))
                                    }
                                }
                            }
                            IconButton(onClick = onOpenSettings) {
                                Icon(Icons.Default.Settings, stringResource(R.string.settings))
                            }
                            IconButton(
                                enabled = state.isBackendConfigured && !state.isMutating,
                                onClick = model::refresh,
                            ) {
                                Icon(Icons.Default.Refresh, stringResource(R.string.refresh))
                            }
                        },
                    )
                }
            },
            floatingActionButton = {
                if (!detailCoversWindow && state.isBackendConfigured) {
                    FloatingActionButton(onClick = {
                        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                        model.openEditor()
                    }) {
                        Icon(Icons.Default.Add, stringResource(R.string.new_entry))
                    }
                }
            },
            snackbarHost = { SnackbarHost(snackbarHost) },
        ) { padding ->
            Column(Modifier.padding(padding).consumeWindowInsets(padding).fillMaxSize()) {
                if (!detailCoversWindow) {
                    AccountBanner(state, model.canSignIn(), onSignIn, onSignInAgain = {
                        model.signIn(SignInIntent.SIGN_IN)
                    })
                    DeviceNotesBanner(state, onOpenSettings)
                }
                OfflineStatus(state, model::retryPending, openReview) { confirmDiscardId = it }
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    if (showingMap) {
                        MapDestination(
                            state = state,
                            selected = mapSelected,
                            sidePane = expanded,
                            onRefresh = model::refresh,
                            onOpenSettings = onOpenSettings,
                            onSelect = { mapSelectedId = it },
                        ) { entry, onClose, closeIsBack ->
                            EntryDetailPane(
                                entry = entry,
                                state = state,
                                onEdit = { model.openEditor(entry.id) },
                                onDelete = { requestDelete(entry.id) },
                                loadPhoto = { photoId -> model.loadEntryPhoto(entry.id, photoId) },
                                loadAudio = { audioId -> model.loadEntryAudio(entry.id, audioId) },
                                onClose = onClose,
                                closeIsBack = closeIsBack,
                            )
                        }
                    } else {
                        NotesListDetail(
                            navigator = listNavigator,
                            listPane = {
                                EntryList(
                                    state,
                                    Modifier,
                                    model::refresh,
                                    onOpenSettings,
                                    onCreateEntry = { model.openEditor() },
                                    onOpenEntry = openEntry,
                                )
                            },
                            detailPane = { key ->
                                val showClose = listNavigator.isDetailAlone()
                                when (val detail = NoteDetail.decode(key)) {
                                    is NoteDetail.Entry -> state.entries.find { it.id == detail.id }?.let { entry ->
                                        EntryDetailPane(
                                            entry = entry,
                                            state = state,
                                            onEdit = { model.openEditor(entry.id) },
                                            onDelete = { requestDelete(entry.id) },
                                            loadPhoto = { photoId -> model.loadEntryPhoto(entry.id, photoId) },
                                            loadAudio = { audioId -> model.loadEntryAudio(entry.id, audioId) },
                                            onClose = if (showClose) closeNoteDetail else null,
                                            closeIsBack = true,
                                        )
                                    }

                                    is NoteDetail.Review -> PendingReviewPane(
                                        model,
                                        state,
                                        detail.requestId,
                                        closeNoteDetail,
                                    )

                                    null -> Unit
                                }
                            },
                        )
                    }
                }
            }
        }
    }

    state.editor?.let { editor ->
        val tagsInUse = remember(state.entries) { allTags(state.entries) }
        val originalLoadError = if (editor.needsOriginalEntry && !state.isRefreshing) {
            state.refreshError ?: R.string.edit_entry_missing
        } else {
            null
        }
        EntryEditorDialog(
            editor = editor,
            originalLoadError = originalLoadError,
            onRetryOriginal = if (state.isBackendConfigured) model::refresh else null,
            onDismiss = model::dismissEditor,
            onDiscardDraft = if (state.offlineEnabled) model::discardDraft else null,
            canSubmit = !state.isMutating,
            onTitleChange = model::changeTitle,
            onNoteChange = model::changeNote,
            onObservedAtChange = model::changeObservedAt,
            onLocationIntentChange = model::changeLocationIntent,
            onSavedLocationIntentChange = model::changeSavedLocationIntent,
            onRequestLocation = {
                if (lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED) && pendingPermissionEditorId == null &&
                    model.requestLocation(editor.id, context.locationGrant() != LocationGrant.None)
                ) {
                    pendingPermissionEditorId = editor.id
                    permissionLauncher.launch(LOCATION_PERMISSIONS)
                }
            },
            onCancelLocation = model::stopLocationCapture,
            tagActions = EditorTagActions(
                tagsInUse = tagsInUse,
                onInputChange = model::changeTagInput,
                onCommit = model::commitTagInput,
                onAdd = model::addTag,
                onRemove = model::removeTag,
            ),
            photoActions = EditorPhotoActions(
                maxPhotos = model.maxPhotos,
                canRestoreSavedPhotos = model.canRestoreSavedPhotos(editor),
                onPick = { photoActions.pick(editor.id, openPhotoSlots) },
                onCapture = { photoActions.capture(editor.id) },
                onCancel = model::cancelPhotoProcessing,
                onRemoveSaved = model::removeSavedPhoto,
                onRemoveNew = model::removeNewPhoto,
                onRestoreSaved = model::restoreSavedPhotos,
                loadSaved = { photoId -> model.loadEntryPhoto(checkNotNull(editor.entryId), photoId) },
            ),
            audioActions = EditorAudioActions(
                maxSeconds = model.maxAudioSeconds,
                onRecord = { audioActions.record(editor.id) },
                onStop = audioActions.stop,
                onCancel = audioActions.cancel,
                onRemove = model::removeAudio,
                onRestoreSaved = model::restoreSavedAudio,
                loadSaved = { audioId -> model.loadEntryAudio(checkNotNull(editor.entryId), audioId) },
            ),
            onSave = model::saveEntry,
        )
        // Closing the editor discards a recording that is still running.
        DisposableEffect(editor.id) {
            onDispose { audioActions.cancel() }
        }
    }
    if (confirmDelete != null) {
        DeleteEntryDialog(
            entry = confirmDelete,
            isDeleting = state.deletingId == confirmDelete.id,
            canDelete = !state.isMutating &&
                !(state.offlineEnabled && state.isRefreshing && !state.hasPendingEdit(confirmDelete.id)),
            confirmation = state.accountMode.deleteConfirmation(),
            error = state.deleteError,
            failure = state.deleteFailure,
            onDismiss = { if (state.deletingId == null) confirmDeleteId = null },
            onDelete = { model.deleteEntry(confirmDelete.id) },
        )
    }
    if (confirmDiscard != null) {
        AlertDialog(
            onDismissRequest = { confirmDiscardId = null },
            title = { Text(stringResource(R.string.offline_discard_pending_question)) },
            text = { Text(stringResource(R.string.offline_discard_pending_confirmation, confirmDiscard.title)) },
            confirmButton = {
                TextButton(enabled = !state.isMutating, onClick = {
                    model.discardPending(confirmDiscard.requestId)
                    confirmDiscardId = null
                }) { Text(stringResource(R.string.offline_discard_first)) }
            },
            dismissButton = {
                TextButton(onClick = { confirmDiscardId = null }) { Text(stringResource(R.string.cancel)) }
            },
        )
    }
}

/**
 * The located notes map with the selected note in a side pane when [sidePane] is set,
 * or covering the map until back or the back arrow closes it.
 */
@Composable
private fun MapDestination(
    state: FieldlogUiState,
    selected: LogEntry?,
    sidePane: Boolean,
    onRefresh: () -> Unit,
    onOpenSettings: () -> Unit,
    onSelect: (String?) -> Unit,
    detailPane: @Composable (entry: LogEntry, onClose: () -> Unit, closeIsBack: Boolean) -> Unit,
) {
    if (selected != null && !sidePane) {
        detailPane(selected, { onSelect(null) }, true)
        return
    }
    Row(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f).fillMaxHeight()) {
            key(state.backendOverride, state.accountScope) {
                EntryMap(state, onRefresh, onOpenSettings) { onSelect(it) }
            }
        }
        if (selected != null) {
            VerticalDivider()
            Box(Modifier.width(MapDetailPaneWidth).fillMaxHeight()) {
                detailPane(selected, { onSelect(null) }, false)
            }
        }
    }
}

/** Loads the exact queued submission for review, closing the pane when the save is no longer queued. */
@Composable
private fun PendingReviewPane(
    model: FieldlogViewModel,
    state: FieldlogUiState,
    requestId: String,
    onClose: () -> Unit,
) {
    if (state.pending.none { it.requestId == requestId }) return
    key(state.backendOverride, state.accountScope, requestId) {
        var submission by remember { mutableStateOf<PendingSave?>(null) }
        LaunchedEffect(requestId) {
            if (submission == null) {
                submission = model.queuedSubmission(requestId)
                if (submission == null) onClose()
            }
        }
        submission?.let { ConflictReview(model, state, it, onClose) }
    }
}

/** Invites device-only users to sign in, and asks expired accounts to sign in again. */
@Composable
private fun AccountBanner(state: FieldlogUiState, canSignIn: Boolean, onSignIn: () -> Unit, onSignInAgain: () -> Unit) {
    val (message, action, onClick) = when (state.accountMode) {
        AccountMode.Local -> Triple(R.string.local_banner, R.string.auth_sign_in, onSignIn)
        AccountMode.SessionExpired -> Triple(R.string.expired_banner, R.string.auth_sign_in_again, onSignInAgain)
        else -> return
    }
    Surface(color = MaterialTheme.colorScheme.secondaryContainer, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(start = 16.dp, end = 8.dp, top = 4.dp, bottom = 4.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(message), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                if (state.isAccountBusy) {
                    CircularProgressIndicator(Modifier.padding(12.dp).size(20.dp))
                } else if (canSignIn) {
                    TextButton(onClick = onClick) { Text(stringResource(action)) }
                }
            }
            state.accountError?.let { ErrorText(it) }
        }
    }
}

/** Surfaces unmoved device notes after sign-in with a direct shortcut to Settings. */
@Composable
private fun DeviceNotesBanner(state: FieldlogUiState, onOpenSettings: () -> Unit) {
    if (state.accountMode != AccountMode.SignedIn || !state.hasDeviceNotes || state.transferDestination == null) return
    Surface(color = MaterialTheme.colorScheme.secondaryContainer, modifier = Modifier.fillMaxWidth()) {
        Row(
            Modifier.padding(start = 16.dp, end = 8.dp, top = 4.dp, bottom = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                stringResource(R.string.device_notes_banner),
                Modifier.weight(1f),
                style = MaterialTheme.typography.bodyMedium,
            )
            TextButton(onClick = onOpenSettings) { Text(stringResource(R.string.settings)) }
        }
    }
}

@Composable
private fun OfflineStatus(
    state: FieldlogUiState,
    onRetry: () -> Unit,
    onReview: (String) -> Unit,
    onDiscard: (String) -> Unit,
) {
    if (state.pending.isEmpty() && state.cacheError == null && state.draftOpenError == null) return
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)) {
        state.cacheError?.let { ErrorText(it) }
        state.draftOpenError?.let { ErrorText(it) }
        val first = state.pending.firstOrNull { it.requestId !in state.conflicts }
        if (state.pending.isNotEmpty()) {
            Text(
                pluralStringResource(R.plurals.offline_pending_count, state.pending.size, state.pending.size),
                Modifier.semantics {
                    heading()
                    liveRegion = LiveRegionMode.Polite
                },
                style = MaterialTheme.typography.titleSmall,
            )
            when {
                state.isSyncing -> Text(stringResource(R.string.offline_syncing))
                state.isDiscardingPending -> Text(stringResource(R.string.offline_discarding))
                state.syncError != null -> ErrorText(state.syncError, state.syncFailure)
                state.conflicts.isNotEmpty() -> Text(stringResource(R.string.offline_sync_conflict))
                else -> Text(stringResource(R.string.offline_waiting_to_sync))
            }
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TextButton(enabled = !state.isMutating, onClick = onRetry) {
                    Text(stringResource(R.string.offline_retry_sync))
                }
                if (first != null) {
                    TextButton(
                        enabled = !state.isMutating,
                        onClick = { onDiscard(first.requestId) },
                        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
                    ) {
                        Text(stringResource(R.string.offline_discard_first))
                    }
                }
            }
            Column(Modifier.heightIn(max = 144.dp).verticalScroll(rememberScrollState())) {
                state.pending.forEach { save ->
                    val label = stringResource(
                        if (save.isDelete) R.string.pending_delete_title else R.string.conflict_review,
                        save.title,
                    )
                    // A queued delete has nothing to edit, so only its conflict opens a review.
                    if (save.isDelete && save.requestId !in state.conflicts) {
                        Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) {
                            Text(label)
                            Text(pendingDetails(save), style = MaterialTheme.typography.bodySmall)
                        }
                    } else {
                        TextButton(enabled = state.offlineEnabled, onClick = { onReview(save.requestId) }) {
                            Column {
                                Text(label)
                                Text(pendingDetails(save), style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
            }
        }
    }
}

/** The kind of a queued save, when it was queued, and whether it adds photos, joined into one line. */
@Composable
private fun pendingDetails(save: PendingSaveSummary): String {
    val context = regionalFormatContext()
    val queued = remember(save.queuedAt, context) {
        save.queuedAt?.let { Date.from(it) }?.let {
            DateFormat.getDateFormat(context).format(it) + " " + DateFormat.getTimeFormat(context).format(it)
        }
    }
    return listOfNotNull(
        stringResource(
            when {
                save.isDelete -> R.string.pending_deleted_note
                save.entryId == null -> R.string.pending_new_note
                else -> R.string.pending_edited_note
            },
        ),
        queued,
        if (save.hasPhoto) stringResource(R.string.pending_includes_photos) else null,
        if (save.hasAudio) stringResource(R.string.pending_includes_audio) else null,
    ).joinToString(" · ")
}
