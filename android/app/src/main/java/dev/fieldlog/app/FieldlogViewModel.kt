package dev.fieldlog.app

import android.util.Log
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider.AndroidViewModelFactory.Companion.APPLICATION_KEY
import androidx.lifecycle.createSavedStateHandle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.fieldlog_core.AccountProfile
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.DraftIssue
import uniffi.fieldlog_core.EntryAudioCheck
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EraseState
import uniffi.fieldlog_core.ErrorKind
import uniffi.fieldlog_core.ErrorReport
import uniffi.fieldlog_core.FieldlogClient
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.OfflineException
import uniffi.fieldlog_core.OfflineStore
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.SyncEngine
import uniffi.fieldlog_core.SyncSnapshot
import uniffi.fieldlog_core.entryAudioLimits
import uniffi.fieldlog_core.entryPhotoLimits
import uniffi.fieldlog_core.entryTextLimits
import uniffi.fieldlog_core.errorReport
import uniffi.fieldlog_core.inspectEntryAudio
import uniffi.fieldlog_core.newEntryId
import uniffi.fieldlog_core.normalizedTag
import uniffi.fieldlog_core.validateDraft
import java.time.Instant
import uniffi.fieldlog_core.errorKind as coreErrorKind
import uniffi.fieldlog_core.mergeEntries as coreMergeEntries

internal class FieldlogViewModel(
    savedState: SavedStateHandle,
    private val preferences: FieldlogPreferences,
    private val createClient: (String) -> EntryClient,
    locationProvider: CurrentLocationProvider,
    validate: (EntryDraft) -> List<DraftIssue> = ::validateDraft,
    newId: () -> String = ::newEntryId,
    private val createOfflineStore: ((String) -> OfflineFieldlogStore)? = null,
    override val storageDispatcher: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(1),
    private val accountServices: AccountServices? = null,
    private val deployment: AppDeployment = AppDeployment.Development,
    private val localNotes: LocalNotes? = null,
    private val createSyncEngine: (EntryClient, OfflineFieldlogStore) -> FieldlogSyncEngine? = ::defaultSyncEngine,
    private val syncScheduler: SyncScheduler = NoOpSyncScheduler,
    private val merge: (List<LogEntry>, List<LogEntry>, List<String>) -> List<LogEntry> = ::coreMergeEntries,
    private val classify: (FieldlogException) -> ErrorKind = ::coreErrorKind,
    private val describe: (FieldlogException) -> ErrorReport = ::errorReport,
    photoLimit: () -> Int = { entryPhotoLimits().maxPhotos.toInt() },
    normalizeTag: (String) -> String? = ::normalizedTag,
    tagLimit: () -> Int = { entryTextLimits().maxTags.toInt() },
    inspectAudio: (ByteArray) -> EntryAudioCheck = ::inspectEntryAudio,
    audioLimit: () -> Int = { entryAudioLimits().maxSeconds.toInt() },
) : ViewModel(),
    FieldlogSessionHost {
    private data class OfflineSession(
        val store: OfflineFieldlogStore,
        val entries: List<LogEntry>,
        val pending: List<PendingSaveSummary>,
    )

    /** The result of the blocking part of connecting, which the main thread adopts or discards. */
    private sealed interface PreparedConnection {
        /** Everything [install] needs, opened and read without touching view model state. */
        data class Ready(
            val url: String,
            val client: EntryClient,
            val offline: OfflineSession?,
            val engine: FieldlogSyncEngine?,
            val syncSnapshot: SyncSnapshot?,
            val queueUnreadable: Boolean,
            val session: AccountSession?,
            val scope: String?,
            val profile: Pair<AccountProfile?, String?>?,
        ) : PreparedConnection

        /** A failed connection, with a signed-out [session] to keep for the next sign-in. */
        data class Failed(val error: Int, val session: AccountSession? = null) : PreparedConnection
    }

    override var client: EntryClient? = null
    override var offlineStore: OfflineFieldlogStore? = null
    override var syncEngine: FieldlogSyncEngine? = null
    override var authSession: AccountSession? = null
    override var connectionScope: CoroutineScope = newConnectionScope()
        private set

    // Every connection attempt takes a new generation, so a slow launch connection cannot replace a newer one.
    private var connectionGeneration = 0L
    private var refreshJob: Job? = null
    private var refreshAfterMutation = false
    private val photoCache = ByteArrayLruCache(MAX_PHOTO_CACHE_BYTES)

    // A replaced clip gets a new ID, so a cached clip never goes stale.
    private val audioCache = ByteArrayLruCache(MAX_AUDIO_CACHE_BYTES)

    // A quick entry shortcut or tile asked for the new-note editor before a notebook was open.
    private var newNoteRequested = false

    private val _state = MutableStateFlow(
        FieldlogUiState(
            backendOverride = if (deployment == AppDeployment.Development) preferences.backendOverride else "",
            attachLocationByDefault = preferences.attachLocationByDefault,
            loadMapsByDefault = preferences.loadMapsByDefault,
            authIssuer = when (deployment) {
                AppDeployment.Development -> preferences.authIssuer
                AppDeployment.InvalidRelease -> ""
                is AppDeployment.Release -> deployment.issuer
            },
            editor = EditorController.restoreFromSavedState(savedState, validate),
        ),
    )
    override val mutableState: MutableStateFlow<FieldlogUiState> = _state
    val state = _state.asStateFlow()

    // Kept outside the notebook state, because it is the same for every account.
    private val _appearance = MutableStateFlow(preferences.appearance)
    val appearance = _appearance.asStateFlow()

    override val viewModelScope: CoroutineScope
        get() = (this as ViewModel).viewModelScope

    private val accountController = AccountController(this, preferences, accountServices, deployment, localNotes)
    private val editorController = EditorController(
        this,
        savedState,
        locationProvider,
        validate,
        newId,
        photoLimit,
        normalizeTag,
        tagLimit,
        inspectAudio,
        audioLimit,
    )
    private val syncController = SyncController(this, syncScheduler)

    init {
        if (deployment == AppDeployment.InvalidRelease) {
            _state.update { it.copy(editor = null, refreshError = R.string.release_configuration_invalid) }
        } else if (accountServices?.let { runCatching { it.erasurePending() }.getOrDefault(true) } == true) {
            stopForAccount(R.string.auth_sign_in_required)
            accountController.checkAccountErasure()
        } else {
            initializeConnection()
        }
    }

    fun checkAccountErasure() = accountController.checkAccountErasure()

    fun confirmErasureRetry() = accountController.confirmErasureRetry()

    fun finishErasure() = accountController.finishErasure()

    /**
     * Connects to the configured backend without blocking the main thread.
     *
     * The account session, client, and offline store open on [storageDispatcher] while the state shows `isConnecting`.
     * A connection change that starts meanwhile wins, and the late result is closed.
     */
    override fun initializeConnection() {
        val url = resolvedUrl(_state.value.backendOverride)
        val generation = ++connectionGeneration
        val rejected = connectionError(url)
        if (rejected != null) {
            finishInitialization(rejected)
            return
        }
        val issuer = _state.value.authIssuer
        val session = authSession
        _state.update { it.copy(isConnecting = true) }
        viewModelScope.launch {
            // Opened resources must reach either install or close, even when the view model is cleared meanwhile.
            val prepared = withContext(storageDispatcher + NonCancellable) { prepareConnection(url, issuer, session) }
            if (!isActive || generation != connectionGeneration) {
                discard(prepared, session)
                return@launch
            }
            val error = adopt(prepared)
            if (error == null && offlineStore != null) {
                editorController.restoreOfflineEditor(url)
                // Restoring reads the draft on the storage dispatcher, and a newer connection may have started.
                if (generation != connectionGeneration) return@launch
            }
            _state.update { it.copy(isConnecting = false) }
            finishInitialization(error)
        }
    }

    private fun finishInitialization(error: Int?) {
        finishConnecting(error)
        openRequestedNewNote()
    }

    private fun finishConnecting(error: Int?) {
        if (error == null) {
            startConnectionWork()
        } else if (error == R.string.auth_sign_in_required) {
            if (_state.value.authIssuer.isNotEmpty() && accountController.signInRequired) {
                editorController.setEditor(null)
                _state.update { it.copy(refreshError = error) }
                accountController.enterSignedOut()
            } else {
                accountController.signedOut(authSession)
            }
        } else if (error == R.string.auth_https_required && usesDefaultBackend()) {
            // The built-in development backend has no HTTPS, so signing in first needs a backend of its own.
            // Nothing was entered wrong yet, and Welcome leads to the settings and to the device notebook.
            editorController.setEditor(null)
            _state.update { it.copy(refreshError = R.string.auth_sign_in_required) }
            accountController.enterSignedOut()
        } else {
            val refreshError = if (error == R.string.offline_setup_failed || _state.value.authIssuer.isNotEmpty()) {
                error
            } else {
                R.string.backend_unconfigured
            }
            if (error == R.string.auth_invalid_provider) accountController.enterSignedOut()
            _state.update { it.copy(editor = null, refreshError = refreshError) }
        }
    }

    /** Validates backend settings before replacing the active connection. */
    fun saveSettings(url: String, attachLocationByDefault: Boolean): Int? {
        if (_state.value.isAccountBusy || _state.value.erasure != null || _state.value.isConnecting) {
            return R.string.auth_busy
        }
        val backendOverride = url.trim()
        if (deployment == AppDeployment.InvalidRelease) return R.string.release_configuration_invalid
        if (deployment is AppDeployment.Release && backendOverride.isNotEmpty()) return R.string.release_backend_fixed
        val resolved = resolvedUrl(backendOverride)
        if (client == null || resolved != resolvedUrl(_state.value.backendOverride)) {
            if (_state.value.isMutating || editorController.isDraftSaving()) return R.string.backend_busy
            if (_state.value.editor?.draftError == R.string.offline_draft_write_failed) {
                return R.string.offline_draft_write_failed
            }
            val error = connect(resolved)
            if (error == R.string.auth_sign_in_required) {
                val previous = _state.value.backendOverride
                // Keep a rejected account locked even when the development backend changes.
                _state.update { it.copy(backendOverride = backendOverride) }
                if (!accountController.signedOut(authSession)) {
                    _state.update { it.copy(backendOverride = previous) }
                    return R.string.auth_state_save_failed
                }
            } else if (error != null) {
                return error
            }
            editorController.clearEditorState()
            _state.update {
                it.copy(backendOverride = backendOverride, attachLocationByDefault = attachLocationByDefault)
            }
            if (error == null) startConnectionWork()
        } else {
            _state.update {
                it.copy(backendOverride = backendOverride, attachLocationByDefault = attachLocationByDefault)
            }
        }
        preferences.save(backendOverride, attachLocationByDefault)
        return null
    }

    fun clearAccountError() = _state.update { it.copy(accountError = null) }

    fun clearMovedNotes() = _state.update { it.copy(movedNotes = 0) }

    fun clearStatusMessage() = _state.update { it.copy(statusMessage = null) }

    fun setLoadMapsByDefault(enabled: Boolean) {
        _state.update { it.copy(loadMapsByDefault = enabled) }
        preferences.saveLoadMapsByDefault(enabled)
    }

    fun setAppearance(appearance: AppAppearance) {
        _appearance.value = appearance
        preferences.saveAppearance(appearance)
    }

    fun canSignIn(issuer: String = _state.value.authIssuer, backend: String = _state.value.backendOverride): Boolean =
        accountController.canSignIn(issuer, backend)

    fun signIn(intent: SignInIntent) = accountController.signIn(_state.value.authIssuer, intent)

    fun signIn(issuer: String, intent: SignInIntent = SignInIntent.SIGN_IN) = accountController.signIn(issuer, intent)

    fun completePendingSignIn(callbackUrl: String) = accountController.completePendingSignIn(callbackUrl)

    fun cancelPendingSignIn(launchFailed: Boolean = false) = accountController.cancelPendingSignIn(launchFailed)

    fun signOut() = accountController.signOut()

    fun useDevelopmentMode() = accountController.useDevelopmentMode()

    fun continueWithoutAccount() = accountController.continueWithoutAccount()

    fun deleteAccount() = accountController.deleteAccount()

    fun removeDownloads() = accountController.removeDownloads()

    fun confirmTransfer(destination: TransferDestination) = accountController.confirmTransfer(destination)

    override fun resumeTransfer() = accountController.resumeTransfer()

    override fun refresh() {
        val activeClient = client ?: return
        if (_state.value.isMutating) {
            refreshAfterMutation = true
            return
        }
        val store = offlineStore
        if (store != null && _state.value.isRefreshing) return
        refreshJob?.cancel()
        _state.update { it.copy(isRefreshing = true, refreshError = null) }
        refreshJob = connectionScope.launch {
            val result = cancellableResult { activeClient.listEntries() }
            if (client !== activeClient) return@launch
            result.onSuccess { entries ->
                val cacheError = cacheConfirmed(store, entries)
                if (client !== activeClient) return@launch
                _state.update { current ->
                    val editor = current.editor?.let { editor ->
                        val original = if (editor.needsOriginalEntry) entries.find { it.id == editor.entryId } else null
                        if (original !=
                            null
                        ) {
                            editorController.validated(editor.copy(originalEntry = original))
                        } else {
                            editor
                        }
                    }
                    current.copy(
                        // The backend keeps a note until its queued delete syncs, so the list leaves it out.
                        entries = entries.filterNot { it.id in current.pendingDeleteIds },
                        conflictServerEntries = current.conflicts.mapValues { (_, save) ->
                            entries.find { it.id == save.entryId }
                        },
                        hasLoadedEntries = true,
                        isRefreshing = false,
                        editor = editor,
                        cacheError = cacheError,
                    )
                }
            }.onFailure { failure ->
                if (!rejectSession(activeClient, failure)) {
                    logFailure("refresh", failure)
                    val message = failure.messageResource(R.string.refresh_failed)
                    _state.update {
                        it.copy(
                            isRefreshing = false,
                            refreshError = message,
                            refreshFailure = requestFailure(message, failure),
                        )
                    }
                }
            }
            continueOfflineWork()
        }
    }

    fun openEditor(entryId: String? = null) = editorController.openEditor(entryId)

    /**
     * Opens the new-note editor for a quick entry shortcut or tile.
     * While the notebook is still opening, the request waits for it.
     * On the welcome screen it continues into the device notebook first, the way **Continue without an account** does.
     */
    fun requestNewNote() {
        newNoteRequested = true
        openRequestedNewNote()
    }

    fun dismissEditor() = editorController.dismissEditor()

    fun discardDraft() = editorController.discardDraft()

    fun changeTitle(title: String) = editorController.changeTitle(title)

    fun changeNote(note: String) = editorController.changeNote(note)

    fun changeObservedAt(observedAt: Instant?) = editorController.changeObservedAt(observedAt)

    fun changeTagInput(text: String) = editorController.changeTagInput(text)

    fun commitTagInput() = editorController.commitTagInput()

    fun addTag(tag: String) = editorController.addTag(tag)

    fun removeTag(tag: String) = editorController.removeTag(tag)

    fun changeLocationIntent(wantsLocation: Boolean) = editorController.changeLocationIntent(wantsLocation)

    fun changeSavedLocationIntent(remove: Boolean) = editorController.changeSavedLocationIntent(remove)

    fun requestLocation(editorId: String, hasPermission: Boolean): Boolean =
        editorController.requestLocation(editorId, hasPermission)

    fun finishLocationPermission(editorId: String, granted: Boolean, isForeground: Boolean) =
        editorController.finishLocationPermission(editorId, granted, isForeground)

    fun stopLocationCapture() = editorController.stopLocationCapture()

    fun cancelPhotoProcessing() = editorController.cancelPhotoProcessing()

    fun beginPhotoSelection(editorId: String): Boolean = editorController.beginPhotoSelection(editorId)

    /** The most photos one note holds, read from the core on first use. */
    val maxPhotos: Int get() = editorController.maxPhotos

    /** Finishes a camera capture or a picker result with at most one photo, which [load] prepares. */
    fun finishPhotoSelection(
        editorId: String,
        error: Int? = null,
        cleanup: () -> Unit = {},
        load: (suspend () -> ByteArray)? = null,
    ) = editorController.finishPhotoSelection(editorId, error, cleanup, listOfNotNull(load))

    /** Finishes a picker result, appending the photos [loads] prepare in order while the note has room. */
    fun finishPhotoSelection(
        editorId: String,
        error: Int? = null,
        cleanup: () -> Unit = {},
        loads: List<suspend () -> ByteArray>,
    ) = editorController.finishPhotoSelection(editorId, error, cleanup, loads)

    fun removeSavedPhoto(photoId: String) = editorController.removeSavedPhoto(photoId)

    fun removeNewPhoto(index: Int) = editorController.removeNewPhoto(index)

    fun restoreSavedPhotos() = editorController.restoreSavedPhotos()

    fun canRestoreSavedPhotos(editor: EditorUiState): Boolean = editorController.canRestoreSavedPhotos(editor)

    /** Loads one photo of a note, cached by note, photo, and photo revision. */
    suspend fun loadEntryPhoto(entryId: String, photoId: String): ByteArray {
        val activeClient = checkNotNull(client)
        val cacheKey = "$entryId/$photoId#${_state.value.photoRevision}"
        photoCache.get(cacheKey)?.let { return it }
        val jpeg = try {
            activeClient.entryPhoto(entryId, photoId)
        } catch (e: FieldlogException.Unauthenticated) {
            rejectSession(activeClient, e)
            throw e
        }
        currentCoroutineContext().ensureActive()
        if (client !== activeClient) throw CancellationException("Photo backend changed")
        photoCache.put(cacheKey, jpeg)
        return jpeg
    }

    /** The longest recording in seconds, read from the core on first use. */
    val maxAudioSeconds: Int get() = editorController.maxAudioSeconds

    fun requestRecordingPermission(editorId: String): Boolean = editorController.requestRecordingPermission(editorId)

    fun finishRecordingPermission(editorId: String, granted: Boolean): Boolean =
        editorController.finishRecordingPermission(editorId, granted)

    fun beginRecording(editorId: String, startedAtMillis: Long): Boolean =
        editorController.beginRecording(editorId, startedAtMillis)

    fun finishRecording(editorId: String, clip: ByteArray?) = editorController.finishRecording(editorId, clip)

    fun cancelRecording() = editorController.cancelRecording()

    fun removeAudio() = editorController.removeAudio()

    fun restoreSavedAudio() = editorController.restoreSavedAudio()

    /** Loads a note's clip, cached by its ID. */
    suspend fun loadEntryAudio(entryId: String, audioId: String): ByteArray {
        val activeClient = checkNotNull(client)
        audioCache.get(audioId)?.let { return it }
        val clip = try {
            activeClient.entryAudio(entryId, audioId)
        } catch (e: FieldlogException.Unauthenticated) {
            rejectSession(activeClient, e)
            throw e
        }
        currentCoroutineContext().ensureActive()
        if (client !== activeClient) throw CancellationException("Audio backend changed")
        audioCache.put(audioId, clip)
        return clip
    }

    fun saveEntry() = editorController.saveEntry()

    fun clearDeleteError() = _state.update { it.copy(deleteError = null) }

    /**
     * Deletes the note [id] on the backend, or queues the delete in the offline store.
     * A note with a queued edit always queues its delete, which replaces that edit.
     * A delete that fails with a retryable error also queues, so it syncs once the backend is reachable again.
     */
    fun deleteEntry(id: String) {
        val activeClient = client ?: return
        val current = _state.value
        val store = offlineStore
        val entry = current.entries.find { it.id == id } ?: return
        if (current.isMutating) return
        if (current.hasPendingEdit(id)) {
            if (store == null) return
            _state.update { it.copy(deletingId = id, deleteError = null, undoDeletion = null) }
            connectionScope.launch {
                try {
                    queueDelete(store, entry)
                } finally {
                    if (client === activeClient && currentCoroutineContext().isActive) {
                        _state.update { it.copy(deletingId = null) }
                        continueOfflineWork()
                    }
                }
            }
            return
        }
        if (store != null && current.isRefreshing) return
        pauseRefreshForMutation()
        val deleted = DeletedNote(id, entry.title)
        _state.update { it.copy(deletingId = id, deleteError = null, undoDeletion = null) }
        connectionScope.launch {
            try {
                val result = cancellableResult { activeClient.deleteEntry(id) }
                if (client !== activeClient) return@launch
                val failure = result.exceptionOrNull()
                if (store != null && failure != null && errorKind(failure) == ErrorKind.RETRYABLE) {
                    queueDelete(store, entry)
                    return@launch
                }
                result.onSuccess {
                    val entries = _state.value.entries.filterNot { it.id == id }
                    val draftRemoved = storageResult { store?.removeDraft(id) }.isSuccess
                    // Merge instead of writing the visible list, which may lack notes sync just cached.
                    val merged = storageResult { store?.mergeCachedEntries(emptyList(), listOf(id)) }
                    val cacheError = if (merged.isFailure) R.string.offline_cache_failed else null
                    _state.update {
                        it.copy(
                            entries = entries,
                            cacheError = if (draftRemoved) cacheError else R.string.offline_cache_failed,
                            // Synced notes can come back for a while, and device-only notes are gone.
                            undoDeletion = deleted.takeIf { activeClient is AccountClient },
                            statusMessage = if (activeClient is AccountClient) null else R.string.entry_deleted_message,
                        )
                    }
                }.onFailure { failure ->
                    if (!rejectSession(activeClient, failure)) {
                        logFailure("delete", failure)
                        val message = failure.messageResource(R.string.delete_failed)
                        _state.update {
                            it.copy(deleteError = message, deleteFailure = requestFailure(message, failure))
                        }
                    }
                }
            } finally {
                if (client === activeClient && currentCoroutineContext().isActive) {
                    _state.update { it.copy(deletingId = null) }
                    continueOfflineWork()
                }
            }
        }
    }

    /**
     * Queues the delete of [entry] in [store], hides the note, and starts a sync attempt.
     * A queued delete has no undo, because the backend still has the note until the delete syncs.
     */
    private suspend fun queueDelete(store: OfflineFieldlogStore, entry: LogEntry) {
        val activeClient = client
        val queued = storageResult { store.enqueueDelete(entry.id, entry.revision) }
        if (client !== activeClient || offlineStore !== store) return
        queued.onFailure { failure ->
            logFailure("queue delete", failure)
            val error = when (failure) {
                is OfflineException.QueueFull -> R.string.offline_queue_full
                is OfflineException.AlreadyPending -> null
                else -> R.string.offline_delete_enqueue_failed
            }
            _state.update { it.copy(deleteError = error) }
            if (error != null) return
        }
        val pending = storageResult { store.pendingMetadata() }
        _state.update { state ->
            state.copy(
                entries = state.entries.filterNot { it.id == entry.id },
                pending = pending.getOrNull() ?: state.pending,
                cacheError = if (pending.isFailure) R.string.offline_queue_failed else state.cacheError,
                undoDeletion = null,
                statusMessage = R.string.entry_delete_queued,
            )
        }
        syncEngine?.resetBackoff()
        scheduleBackgroundSync()
        if (canRetryAutomatically()) requestSync()
    }

    fun clearUndoDeletion() = _state.update { it.copy(undoDeletion = null) }

    /**
     * Restores the note that [deleteEntry] just deleted, while the backend still keeps it.
     * While another write is running the offer stays, so the undo can be tried again once that write finishes.
     */
    fun undoDelete() {
        val activeClient = client as? AccountClient ?: return
        val current = _state.value
        val deleted = current.undoDeletion ?: return
        if (current.isMutating) return
        val store = offlineStore
        // A list read before the restore must not replace the list that holds the restored note.
        pauseRefreshForMutation()
        _state.update { it.copy(undoDeletion = null, isRestoring = true) }
        connectionScope.launch {
            try {
                val result = cancellableResult { activeClient.restoreEntry(deleted.id) }
                if (client !== activeClient) return@launch
                result.onSuccess { restored ->
                    val merged = storageResult { store?.mergeCachedEntries(listOf(restored), emptyList()) }
                    _state.update {
                        it.copy(
                            entries = mergeEntries(it.entries, listOf(restored), emptyList()),
                            cacheError = if (merged.isFailure) R.string.offline_cache_failed else it.cacheError,
                            statusMessage = R.string.entry_restored_message,
                        )
                    }
                }.onFailure { failure ->
                    if (!rejectSession(activeClient, failure)) {
                        logFailure("restore", failure)
                        _state.update { it.copy(statusMessage = R.string.restore_failed) }
                    }
                }
            } finally {
                if (client === activeClient && currentCoroutineContext().isActive) {
                    _state.update { it.copy(isRestoring = false) }
                    continueOfflineWork()
                }
            }
        }
    }

    fun setForeground(active: Boolean) = syncController.setForeground(active)

    fun onConnectivityRestored() {
        viewModelScope.launch {
            syncController.onConnectivityRestored()
        }
    }

    suspend fun queuedSubmission(requestId: String): PendingSave? = syncController.queuedSubmission(requestId)

    fun retryPending() = syncController.retryPending()

    fun resolveConflict(
        requestId: String,
        decision: ConflictDecision,
        reviewedRevision: ULong?,
        title: String,
        note: String,
        useServerLocation: Boolean = false,
        keepServerPhoto: Boolean = false,
        keepServerAudio: Boolean = false,
    ) = syncController.resolveConflict(
        requestId,
        decision,
        reviewedRevision,
        title,
        note,
        useServerLocation,
        keepServerPhoto,
        keepServerAudio,
    )

    fun discardPending(requestId: String) = syncController.discardPending(requestId)

    override fun onCleared() {
        retireConnection()
    }

    override fun connect(url: String, local: Boolean): Int? {
        // This attempt supersedes a launch connection still in progress, which closes its late result.
        connectionGeneration++
        _state.update { it.copy(isConnecting = false) }
        if (local) return connectLocal()
        connectionError(url)?.let { return it }
        return adopt(prepareConnection(url, _state.value.authIssuer, authSession))
    }

    override fun stopForAccount(
        error: Int,
        keepSession: AccountSession?,
        keepClient: EntryClient?,
        keepStore: OfflineFieldlogStore?,
    ) {
        connectionGeneration++
        syncScheduler.cancel()
        retireConnection(keepClient, keepStore, keepSession)
        editorController.clearEditorState()
        val current = _state.value
        _state.value = FieldlogUiState(
            backendOverride = current.backendOverride,
            attachLocationByDefault = current.attachLocationByDefault,
            loadMapsByDefault = current.loadMapsByDefault,
            authIssuer = current.authIssuer,
            accountMode = current.accountMode,
            isAccountBusy = current.isAccountBusy,
            accountError = current.accountError,
            refreshError = error,
        )
    }

    override fun startConnectionWork() {
        syncController.requestSync()
        refresh()
        accountController.resumeTransfer()
    }

    override fun pauseRefreshForMutation() {
        // A pre-write snapshot must never replace a confirmed local mutation.
        refreshAfterMutation = _state.value.isRefreshing || !_state.value.hasLoadedEntries
        refreshJob?.cancel()
        _state.update { it.copy(isRefreshing = false) }
    }

    override fun resumeRefreshAfterMutation() {
        if (refreshAfterMutation) {
            refreshAfterMutation = false
            refresh()
        }
    }

    override fun markRefreshAfterMutation() {
        refreshAfterMutation = true
    }

    override fun continueOfflineWork() = syncController.continueOfflineWork()

    override fun requestSync(request: SyncRequest) = syncController.requestSync(request)

    override fun scheduleBackgroundSync(delaySeconds: Long) {
        if (_state.value.accountMode != AccountMode.Local) {
            syncScheduler.schedule(delaySeconds)
        }
    }

    override fun canRetryAutomatically(): Boolean = syncController.canRetryAutomatically()

    override fun rejectSession(active: EntryClient, failure: Throwable): Boolean =
        accountController.rejectSession(active, failure)

    override fun isDraftSaving(): Boolean = editorController.isDraftSaving()

    override fun errorKind(error: Throwable): ErrorKind? = (error as? FieldlogException)?.let(classify)

    override fun requestFailure(message: Int, error: Throwable): RequestFailure? =
        (error as? FieldlogException)?.let { RequestFailure(message, describe(it)) }

    override fun mergeEntries(entries: List<LogEntry>, saved: List<LogEntry>, removedIds: List<String>) =
        merge(entries, saved, removedIds)

    override suspend fun cacheConfirmed(store: OfflineFieldlogStore?, entries: List<LogEntry>): Int? {
        if (store == null) return null
        return if (storageResult { store.cacheEntries(entries) }.isFailure) R.string.offline_cache_failed else null
    }

    override suspend fun <T> storageResult(block: () -> T): Result<T> =
        cancellableResult { withContext(storageDispatcher) { block() } }

    override fun resolvedUrl(backendOverride: String): String = when (deployment) {
        AppDeployment.Development -> backendOverride.ifEmpty { BuildConfig.API_BASE_URL }
        AppDeployment.InvalidRelease -> ""
        is AppDeployment.Release -> deployment.apiBaseUrl
    }

    private fun usesDefaultBackend(): Boolean =
        deployment == AppDeployment.Development && resolvedUrl(_state.value.backendOverride) == BuildConfig.API_BASE_URL

    private fun newConnectionScope(): CoroutineScope {
        val context = viewModelScope.coroutineContext
        return CoroutineScope(context + SupervisorJob(context[Job]))
    }

    private fun connectLocal(): Int? {
        val notes = localNotes ?: return R.string.local_notes_unavailable
        var replacement: EntryClient? = null
        var store: OfflineFieldlogStore? = null
        try {
            replacement = notes.createClient()
            val local = notes.createStore()
            store = local
            // Transfers remove notes from the notebook while this local cache is closed.
            // Publish only the authoritative notebook read from refresh(), never its pre-transfer snapshot.
            val offline = OfflineSession(local, emptyList(), local.pendingMetadata())
            install(ready(url = "", replacement, offline, session = null, scope = null))
            return null
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            replacement?.close()
            store?.close()
            return R.string.offline_setup_failed
        }
    }

    /** Checks the settings that reject a connection before anything is opened. */
    private fun connectionError(url: String): Int? {
        if (deployment == AppDeployment.InvalidRelease) return R.string.release_configuration_invalid
        if (deployment is AppDeployment.Release &&
            (url != deployment.apiBaseUrl || _state.value.authIssuer != deployment.issuer)
        ) {
            return R.string.release_configuration_invalid
        }
        if (url.isNotEmpty() && !isHttpUrl(url)) return R.string.backend_url_invalid
        val issuer = _state.value.authIssuer
        if (issuer.isNotEmpty()) {
            if (!isSecureUrl(issuer)) return R.string.auth_invalid_issuer
            if (!isSecureUrl(url)) return R.string.auth_https_required
            if (accountController.signInRequired) return R.string.auth_sign_in_required
            if (accountServices == null) return R.string.auth_unavailable
        } else if (deployment != AppDeployment.Development || !preferences.developmentMode) {
            return R.string.auth_sign_in_required
        }
        return null
    }

    /**
     * Opens the account session, client, and offline store for [url], and reads the cached notes.
     *
     * This blocks on Keystore, file, and FFI work and reads no view model state, so it can run on any thread.
     * A failure closes everything it opened, except a signed-out session that is returned to keep.
     */
    private fun prepareConnection(url: String, issuer: String, session: AccountSession?): PreparedConnection {
        val services = accountServices
        var candidate: AccountSession? = null
        var replacement: EntryClient? = null
        var store: OfflineFieldlogStore? = null
        var keepCandidate = false
        var prepared = false
        try {
            var scope: String? = null
            if (issuer.isNotEmpty()) {
                if (services == null) return PreparedConnection.Failed(R.string.auth_unavailable)
                candidate = session ?: try {
                    services.createSession(issuer)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    return PreparedConnection.Failed(connectFailure(ConnectStep.Session, e))
                }
                scope = try {
                    candidate.accountScope()
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    keepCandidate = e is AuthException.NotSignedIn
                    return failed(ConnectStep.AccountScope, e, candidate.takeIf { keepCandidate })
                }
            }
            replacement = try {
                if (candidate == null || services == null || scope == null) {
                    createClient(url)
                } else {
                    services.createClient(url, candidate, scope)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                keepCandidate = e is FieldlogException.Unauthenticated
                return failed(ConnectStep.Client, e, candidate.takeIf { keepCandidate })
            }
            val offline = try {
                store = if (scope == null || services == null) {
                    createOfflineStore?.invoke(url)
                } else {
                    services.createStore(url, scope)
                }
                store?.let { OfflineSession(it, it.cachedEntries(), it.pendingMetadata()) }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                return failed(ConnectStep.OfflineStore, e, session = null)
            }
            val ready = ready(url, replacement, offline, candidate, scope)
            prepared = true
            return ready
        } finally {
            if (!prepared) {
                replacement?.close()
                store?.close()
                if (candidate !== session && !keepCandidate) candidate?.close()
            }
        }
    }

    private fun failed(step: ConnectStep, error: Exception, session: AccountSession?) =
        PreparedConnection.Failed(connectFailure(step, error), session)

    /** Creates the sync engine and reads its snapshot and the account profile. This blocks on FFI work. */
    private fun ready(
        url: String,
        replacement: EntryClient,
        offline: OfflineSession?,
        session: AccountSession?,
        scope: String?,
    ): PreparedConnection.Ready {
        val engine = offline?.let { createSyncEngine(replacement, it.store) }
        val snapshot = engine?.let { runCatching { it.snapshot() } }
        snapshot?.exceptionOrNull()?.let { logFailure("read sync snapshot", it) }
        return PreparedConnection.Ready(
            url = url,
            client = replacement,
            offline = offline,
            engine = engine,
            syncSnapshot = snapshot?.getOrNull(),
            // Without the snapshot the queue shows no conflicts, so the user is told the queue could not be read.
            queueUnreadable = snapshot?.isFailure == true,
            session = session,
            scope = scope,
            profile = session?.let { cancellableProfile(it) },
        )
    }

    /** Installs [prepared] on the main thread, or keeps its signed-out session and returns its error. */
    private fun adopt(prepared: PreparedConnection): Int? = when (prepared) {
        is PreparedConnection.Failed -> {
            val kept = prepared.session
            if (kept != null && authSession == null) {
                authSession = kept
            } else if (kept !== authSession) {
                kept?.close()
            }
            prepared.error
        }

        is PreparedConnection.Ready -> {
            if (prepared.scope != null) preferences.saveDownloadTarget(prepared.url to prepared.scope)
            install(prepared)
            _state.update {
                it.copy(transferDestination = prepared.scope?.let { key -> TransferDestination(prepared.url, key) })
            }
            null
        }
    }

    /** Closes a connection prepared for a launch that a newer connection replaced. */
    private fun discard(prepared: PreparedConnection, previousSession: AccountSession?) {
        when (prepared) {
            is PreparedConnection.Failed -> if (prepared.session !== previousSession) prepared.session?.close()

            is PreparedConnection.Ready -> {
                prepared.engine?.close()
                prepared.client.close()
                prepared.offline?.store?.close()
                if (prepared.session !== previousSession) prepared.session?.close()
            }
        }
    }

    private fun install(prepared: PreparedConnection.Ready) {
        val offline = prepared.offline
        val scope = prepared.scope
        retireConnection(prepared.client, offline?.store, prepared.session)
        client = prepared.client
        offlineStore = offline?.store
        syncEngine = prepared.engine
        authSession = prepared.session
        val current = _state.value
        _state.value = FieldlogUiState(
            entries = offline?.entries.orEmpty(),
            hasLoadedEntries = offline?.entries?.isNotEmpty() == true,
            editor = current.editor,
            backendOverride = current.backendOverride,
            attachLocationByDefault = current.attachLocationByDefault,
            loadMapsByDefault = current.loadMapsByDefault,
            authIssuer = current.authIssuer,
            accountScope = scope,
            accountMode = when {
                scope != null -> AccountMode.SignedIn
                prepared.client is LocalEntryClient -> AccountMode.Local
                else -> AccountMode.Anonymous
            },
            accountProfile = prepared.profile?.first,
            accountManagementUrl = prepared.profile?.second,
            isSignedIn = scope != null,
            isConnecting = current.isConnecting,
            isAccountBusy = current.isAccountBusy,
            accountError = current.accountError,
            isBackendConfigured = true,
            offlineEnabled = offline != null,
            pending = prepared.syncSnapshot?.pending?.toSummaries() ?: offline?.pending.orEmpty(),
            conflicts = prepared.syncSnapshot?.conflicts?.toConflictMap().orEmpty(),
            cacheError = if (prepared.queueUnreadable) R.string.offline_queue_failed else null,
        )
    }

    private fun openRequestedNewNote() {
        val current = _state.value
        if (!newNoteRequested || current.isConnecting) return
        newNoteRequested = false
        // Account deletion owns the screen until it finishes, so the request ends here.
        if (current.checkingErasure || current.erasure != null) return
        if (current.accountMode == AccountMode.Welcome) continueWithoutAccount()
        if (client != null) openEditor()
    }

    private fun cancellableProfile(session: AccountSession): Pair<AccountProfile?, String?> {
        val profile = try {
            session.accountProfile()
        } catch (_: AuthException) {
            null
        }
        val url = try {
            session.accountManagementUrl()
        } catch (_: AuthException) {
            null
        }
        return profile to url
    }

    private fun retireConnection(
        keepClient: EntryClient? = null,
        keepStore: OfflineFieldlogStore? = null,
        keepSession: AccountSession? = null,
    ) {
        connectionScope.cancel()
        connectionScope = newConnectionScope()
        refreshJob = null
        refreshAfterMutation = false
        photoCache.evictAll()
        audioCache.evictAll()
        accountController.onConnectionRetired()
        editorController.onConnectionRetired()
        syncController.onConnectionRetired()
        syncEngine?.close()
        syncEngine = null
        if (client !== keepClient) client?.close()
        if (offlineStore !== keepStore) offlineStore?.close()
        if (authSession !== keepSession) authSession?.close()
        client = null
        offlineStore = null
        authSession = null
    }

    companion object {
        private const val MAX_PHOTO_CACHE_BYTES = 16 * 1024 * 1024

        // About eight clips at the largest size the core accepts.
        private const val MAX_AUDIO_CACHE_BYTES = 5 * 1024 * 1024

        val Factory = viewModelFactory {
            initializer {
                val application = checkNotNull(this[APPLICATION_KEY])
                val deployment = resolveAppDeployment()
                FieldlogViewModel(
                    createSavedStateHandle(),
                    AndroidFieldlogPreferences(application),
                    { RustEntryClient(FieldlogClient(it)) },
                    AndroidCurrentLocationProvider(application),
                    createOfflineStore = { url ->
                        RustOfflineFieldlogStore(
                            OfflineStore(application.noBackupFilesDir.resolve("offline").absolutePath, url),
                        )
                    },
                    accountServices = AndroidAccountServices(application),
                    deployment = deployment,
                    localNotes = AndroidLocalNotes(application),
                    syncScheduler = WorkManagerSyncScheduler(application),
                )
            }
        }
    }
}

internal suspend fun <T> cancellableResult(block: suspend () -> T): Result<T> = try {
    Result.success(block().also { currentCoroutineContext().ensureActive() })
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    currentCoroutineContext().ensureActive()
    Result.failure(e)
}

internal fun defaultSyncEngine(client: EntryClient, store: OfflineFieldlogStore): FieldlogSyncEngine? {
    val nativeStore = (store as? RustOfflineFieldlogStore)?.store ?: return null
    return when (client) {
        is RustEntryClient -> RustSyncEngine(SyncEngine(client.nativeClient, nativeStore))
        is RustLocalEntryClient -> RustSyncEngine(SyncEngine.newLocal(client.nativeNotebook, nativeStore))
        else -> null
    }
}

private fun Throwable.messageResource(fallback: Int): Int = when (this) {
    is FieldlogException.Network, is FieldlogException.RetryableServer -> R.string.network_error
    else -> fallback
}

/** Logs only fixed operation names and exception classes, never note text, coordinates, photos, or tokens. */
private fun logFailure(operation: String, failure: Throwable) {
    runCatching { Log.w("Fieldlog", "$operation failed: ${failure.javaClass.simpleName}") }
}

/** Bounded in-memory LRU cache for downloaded photos or clips, cleared whenever the account or backend changes. */
private class ByteArrayLruCache(private val maxBytes: Int) {
    private val entries = LinkedHashMap<String, ByteArray>(16, 0.75f, true)
    private var currentBytes = 0

    @Synchronized
    fun get(key: String): ByteArray? = entries[key]

    @Synchronized
    fun put(key: String, value: ByteArray) {
        if (value.size > maxBytes) return
        entries.remove(key)?.let { currentBytes -= it.size }
        entries[key] = value
        currentBytes += value.size
        val iterator = entries.entries.iterator()
        while (currentBytes > maxBytes && iterator.hasNext()) {
            val eldest = iterator.next()
            currentBytes -= eldest.value.size
            iterator.remove()
        }
    }

    @Synchronized
    fun evictAll() {
        entries.clear()
        currentBytes = 0
    }
}

/** A step of connecting to a backend, which decides how its failure is reported. */
internal enum class ConnectStep { Session, AccountScope, Client, OfflineStore }

/** The message shown when [step] of connecting fails with [error]. */
internal fun connectFailure(step: ConnectStep, error: Exception): Int = when (step) {
    ConnectStep.Session -> when (error) {
        is DevelopmentTlsConfigurationException -> R.string.auth_development_tls_invalid
        is AuthException -> error.accountErrorResource()
        else -> R.string.auth_unavailable
    }

    ConnectStep.AccountScope -> when (error) {
        is AuthException.NotSignedIn -> R.string.auth_sign_in_required
        is AuthException -> error.accountErrorResource()
        else -> R.string.auth_unavailable
    }

    ConnectStep.Client -> when (error) {
        is DevelopmentTlsConfigurationException -> R.string.auth_development_tls_invalid
        is FieldlogException.InvalidInput -> R.string.backend_url_invalid
        is FieldlogException.Unauthenticated -> R.string.auth_sign_in_required
        else -> R.string.backend_config_error
    }

    ConnectStep.OfflineStore -> R.string.offline_setup_failed
}
