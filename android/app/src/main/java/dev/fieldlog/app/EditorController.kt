package dev.fieldlog.app

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.fieldlog_core.DraftIssue
import uniffi.fieldlog_core.EntryAudioCheck
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.ErrorKind
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.LocalDraft
import uniffi.fieldlog_core.OfflineException
import uniffi.fieldlog_core.PendingSave
import java.time.Instant

/**
 * Owns note editor state, SavedState restoration, local drafts, location/photo capture, tags, and save submission.
 * [normalizeTag] stores a typed tag the way saving does, or returns null for a tag that saving rejects.
 */
internal class EditorController(
    private val host: FieldlogSessionHost,
    private val savedState: SavedStateHandle,
    private val locationProvider: CurrentLocationProvider,
    private val validate: (EntryDraft) -> List<DraftIssue>,
    private val newId: () -> String,
    photoLimit: () -> Int,
    private val normalizeTag: (String) -> String?,
    tagLimit: () -> Int,
    private val inspectAudio: (ByteArray) -> EntryAudioCheck,
    audioLimit: () -> Int,
) {
    private data class SaveAttempt(
        val draft: EntryDraft,
        val requestId: String,
        val jpegs: List<JpegBytes>,
        val audio: RecordedAudio?,
    )

    /** The most photos one note holds, read on first use so tests can run without the native core. */
    val maxPhotos: Int by lazy(photoLimit)

    /** The most tags one note holds, read on first use so tests can run without the native core. */
    val maxTags: Int by lazy(tagLimit)

    /** The longest recording in seconds, read on first use so tests can run without the native core. */
    val maxAudioSeconds: Int by lazy(audioLimit)

    private var draftJob: Job? = null
    private var openJob: Job? = null
    private var locationJob: Job? = null
    private var photoJob: Job? = null
    private var lastAttempt: SaveAttempt? = null

    fun isDraftSaving(): Boolean = draftJob?.isCompleted == false

    fun onConnectionRetired() {
        openJob = null
        draftJob = null
        locationJob = null
        photoJob = null
    }

    /** Opens the editor for a new note or [entryId], restoring its offline draft read on the storage dispatcher. */
    fun openEditor(entryId: String? = null) {
        val current = host.mutableState.value
        if (host.client == null || current.editor != null || current.isMutating || openJob?.isActive == true ||
            entryId?.let(current::hasPendingEdit) == true
        ) {
            return
        }
        if (entryId != null && current.entries.none { it.id == entryId }) return
        val store = host.offlineStore
        if (store == null) {
            showEditor(entryId, draft = null)
            return
        }
        openJob = host.connectionScope.launch {
            val draft = host.storageResult { store.draft(entryId) }.getOrElse {
                host.mutableState.update { it.copy(draftOpenError = R.string.offline_draft_read_failed) }
                return@launch
            }
            val latest = host.mutableState.value
            if (host.offlineStore !== store || latest.editor != null || latest.isMutating ||
                entryId?.let(latest::hasPendingEdit) == true
            ) {
                return@launch
            }
            showEditor(entryId, draft)
        }
    }

    fun dismissEditor() {
        val editor = host.mutableState.value.editor ?: return
        if (editor.isSaving) return
        if (host.offlineStore == null) {
            closeEditor()
        } else {
            finishOfflineDraft(discard = false)
        }
    }

    fun discardDraft() = finishOfflineDraft(discard = true)

    fun changeTitle(title: String) = editDraft { it.copy(title = title) }

    fun changeNote(note: String) = editDraft { it.copy(note = note) }

    /**
     * Updates the tag being typed.
     * A comma ends a tag, so each finished part becomes a chip and the text after the last comma stays in the field.
     */
    fun changeTagInput(text: String) = editDraft { it.withTypedTags(text, finished = false) }

    /** Adds the typed tags as chips, as the keyboard's done action does, and clears the field when they are added. */
    fun commitTagInput() = editDraft { it.withTypedTags(it.tagInput, finished = true) }

    /** Adds a suggested [tag] and clears the typed text, which the suggestion completes. */
    fun addTag(tag: String) = editDraft { editor ->
        val edited = editor.copy(tagIssue = null).withTag(tag)
        if (edited.tagIssue == null) edited.copy(tagInput = "") else edited
    }

    /** Removes [tag] from the note. */
    fun removeTag(tag: String) = editDraft { it.copy(tags = it.tags - tag, tagIssue = null) }

    /** Sets the observation time the note saves with, or null to keep its default time. */
    fun changeObservedAt(observedAt: Instant?) = editDraft { it.copy(observedAt = observedAt) }

    fun changeLocationIntent(wantsLocation: Boolean) {
        editDraft {
            locationJob?.cancel()
            it.copy(wantsLocation = wantsLocation, location = EditorLocation.Idle)
        }
    }

    fun changeSavedLocationIntent(remove: Boolean) {
        editDraft {
            if (!it.isEditing || it.needsOriginalEntry) return@editDraft it
            locationJob?.cancel()
            it.copy(removeSavedLocation = remove, location = EditorLocation.Idle)
        }
    }

    fun requestLocation(editorId: String, hasPermission: Boolean): Boolean {
        val editor = host.mutableState.value.editor ?: return false
        if (editor.id != editorId || editor.isSaving || editor.needsOriginalEntry ||
            (!editor.isEditing && !editor.wantsLocation) ||
            editor.location == EditorLocation.RequestingPermission || editor.location == EditorLocation.Capturing
        ) {
            return false
        }

        if (hasPermission) {
            captureLocation(editor)
            return false
        }
        setEditor(editor.copy(location = EditorLocation.RequestingPermission))
        return true
    }

    fun finishLocationPermission(editorId: String, granted: Boolean, isForeground: Boolean) {
        val editor = host.mutableState.value.editor ?: return
        if (editor.id != editorId || editor.location != EditorLocation.RequestingPermission) return
        when {
            !isForeground -> setEditor(editor.copy(location = EditorLocation.Idle))
            granted -> captureLocation(editor)
            else -> setEditor(editor.copy(location = EditorLocation.Denied))
        }
    }

    fun stopLocationCapture() {
        val editor = host.mutableState.value.editor ?: return
        if (editor.location == EditorLocation.Capturing) {
            locationJob?.cancel()
            setEditor(editor.copy(location = EditorLocation.Idle))
        }
    }

    fun cancelPhotoProcessing() {
        val editor = host.mutableState.value.editor ?: return
        if (editor.photoAcquisition == PhotoAcquisition.Processing) {
            photoJob?.cancel()
            setEditor(editor.copy(photoAcquisition = PhotoAcquisition.Idle))
        }
    }

    fun beginPhotoSelection(editorId: String): Boolean {
        val editor = host.mutableState.value.editor ?: return false
        if (editor.id != editorId || editor.isSaving || editor.needsOriginalEntry ||
            editor.photoAcquisition != PhotoAcquisition.Idle || editor.photoCount >= maxPhotos
        ) {
            return false
        }
        setEditor(editor.copy(photoAcquisition = PhotoAcquisition.AwaitingResult, photoError = null))
        return true
    }

    /**
     * Prepares the photos that [loads] read and appends them to the editor's new photos in order.
     * Photos beyond the note's limit are skipped and reported, and a failed photo leaves the others attached.
     * [cleanup] runs once the result is handled or dropped, so temporary capture files are always removed.
     */
    fun finishPhotoSelection(
        editorId: String,
        error: Int?,
        cleanup: () -> Unit,
        loads: List<suspend () -> ByteArray>,
    ) {
        val editor = host.mutableState.value.editor
        if (editor?.id != editorId || editor.photoAcquisition != PhotoAcquisition.AwaitingResult) {
            cleanup()
            return
        }
        if (loads.isEmpty()) {
            cleanup()
            setEditor(editor.copy(photoAcquisition = PhotoAcquisition.Idle, photoError = error))
            return
        }
        setEditor(editor.copy(photoAcquisition = PhotoAcquisition.Processing))
        val openSlots = (maxPhotos - editor.photoCount).coerceAtLeast(0)
        photoJob = host.connectionScope.launch {
            val prepared = mutableListOf<JpegBytes>()
            var failure: Throwable? = null
            for (load in loads.take(openSlots)) {
                cancellableResult(load)
                    .onSuccess { prepared += JpegBytes(it) }
                    .onFailure { if (failure == null) failure = it }
            }
            val current = host.mutableState.value.editor ?: return@launch
            if (current.id != editorId) return@launch
            setEditor(
                current.copy(
                    photoAcquisition = PhotoAcquisition.Idle,
                    newPhotos = current.newPhotos + prepared,
                    photoError = failure?.photoErrorResource()
                        ?: R.string.photo_limit_reached.takeIf { loads.size > openSlots },
                    saveError = if (prepared.isEmpty()) current.saveError else null,
                ),
            )
        }.also { job -> job.invokeOnCompletion { cleanup() } }
    }

    /** Drops the saved photo [photoId] from the note when it is saved, keeping the other photos in order. */
    fun removeSavedPhoto(photoId: String) = editPhotos { editor ->
        editor.copy(keepPhotoIds = editor.keptSavedPhotos.map { it.id } - photoId)
    }

    /** Drops the new photo at [index] from the editor. */
    fun removeNewPhoto(index: Int) = editPhotos { editor ->
        editor.copy(newPhotos = editor.newPhotos.filterIndexed { i, _ -> i != index })
    }

    /** Keeps every saved photo again, unless the new photos leave too little room for them. */
    fun restoreSavedPhotos() = editPhotos { editor ->
        if (canRestoreSavedPhotos(editor)) editor.copy(keepPhotoIds = null) else editor
    }

    /** Whether [editor] dropped saved photos that fit back next to its new photos. */
    fun canRestoreSavedPhotos(editor: EditorUiState): Boolean = editor.keepPhotoIds != null &&
        editor.originalEntry?.photos.orEmpty().size + editor.newPhotos.size <= maxPhotos

    /** Marks the editor as waiting for the microphone permission, returning whether the caller should ask for it. */
    fun requestRecordingPermission(editorId: String): Boolean {
        val editor = host.mutableState.value.editor ?: return false
        if (editor.id != editorId || !editor.canRecord) return false
        setEditor(editor.copy(recording = AudioRecording.RequestingPermission, audioError = null))
        return true
    }

    /**
     * Ends the permission request, leaving the editor ready to record or explaining a refusal.
     * Returns whether the caller should start recording, which a restored editor that never asked does not.
     */
    fun finishRecordingPermission(editorId: String, granted: Boolean): Boolean {
        val editor = host.mutableState.value.editor ?: return false
        if (editor.id != editorId || editor.recording != AudioRecording.RequestingPermission) return false
        setEditor(
            editor.copy(
                recording = AudioRecording.Idle,
                audioError = if (granted) null else R.string.audio_permission_denied,
            ),
        )
        return granted
    }

    /** Marks the editor as recording since [startedAtMillis], returning whether the caller should start the recorder. */
    fun beginRecording(editorId: String, startedAtMillis: Long): Boolean {
        val editor = host.mutableState.value.editor ?: return false
        if (editor.id != editorId ||
            (!editor.canRecord && editor.recording != AudioRecording.RequestingPermission)
        ) {
            return false
        }
        setEditor(editor.copy(recording = AudioRecording.Recording(startedAtMillis), audioError = null))
        return true
    }

    /**
     * Ends the recording with [clip], or with null when the recorder failed.
     * The core checks the clip, and an accepted clip replaces any saved one when the note saves.
     */
    fun finishRecording(editorId: String, clip: ByteArray?) {
        val editor = host.mutableState.value.editor ?: return
        if (editor.id != editorId || editor.recording !is AudioRecording.Recording) return
        val error = when (val check = clip?.let(inspectAudio)) {
            is EntryAudioCheck.Valid -> {
                val audio = RecordedAudio(checkNotNull(clip), check.durationMs)
                editDraft {
                    it.copy(
                        recording = AudioRecording.Idle,
                        newAudio = audio,
                        removeSavedAudio = false,
                        audioError = null,
                    )
                }
                return
            }

            EntryAudioCheck.TooLarge -> R.string.audio_too_large

            EntryAudioCheck.InvalidDuration, EntryAudioCheck.Unsupported -> R.string.audio_invalid

            null -> R.string.audio_record_failed
        }
        setEditor(editor.copy(recording = AudioRecording.Idle, audioError = error))
    }

    /** Leaves the recording state after the recorder was cancelled, keeping the note's clip as it was. */
    fun cancelRecording() {
        val editor = host.mutableState.value.editor ?: return
        if (editor.recording != AudioRecording.Idle) setEditor(editor.copy(recording = AudioRecording.Idle))
    }

    /** Drops the new recording and the saved clip when the note saves. */
    fun removeAudio() = editAudio { it.copy(newAudio = null, removeSavedAudio = it.originalEntry?.audio != null) }

    /** Keeps the saved clip again in place of a removal or a new recording. */
    fun restoreSavedAudio() = editAudio { it.copy(newAudio = null, removeSavedAudio = false) }

    fun saveEntry() {
        val activeClient = host.client ?: return
        // A typed tag that is not a chip yet belongs to the note, so add it before saving or stop on its issue.
        if (host.mutableState.value.editor?.tagInput?.isNotBlank() == true) {
            commitTagInput()
            if (host.mutableState.value.editor?.tagInput?.isNotBlank() == true) return
        }
        val editor = host.mutableState.value.editor ?: return
        if (host.mutableState.value.isMutating || !editor.canSave ||
            editor.entryId?.let(host.mutableState.value::hasPendingEdit) == true
        ) {
            return
        }
        host.offlineStore?.let {
            enqueueSave(it, editor)
            return
        }

        val draft = editor.draft()
        val jpegs = editor.newPhotos
        val photoEdit = editor.photoEdit()
        val audioEdit = editor.audioEdit()
        val audio = editor.newAudio
        val baseRevision = editor.baseRevision
        val entryId = editor.entryId
        val requestId = if (entryId == null) {
            val id = lastAttempt?.takeIf { it.draft == draft && it.jpegs == jpegs && it.audio == audio }?.requestId
                ?: if (savedState.get<Boolean>(HAS_ATTEMPTED) == true) newId() else editor.id
            rememberAttempt(SaveAttempt(draft, id, jpegs, audio))
            id
        } else {
            null
        }
        stopLocationCapture()
        host.pauseRefreshForMutation()
        setEditor((host.mutableState.value.editor ?: return).copy(isSaving = true, saveError = null))
        host.connectionScope.launch {
            try {
                val result = cancellableResult {
                    if (entryId != null) {
                        activeClient.updateEntryWithMedia(entryId, draft, photoEdit, audioEdit, baseRevision)
                    } else {
                        activeClient.saveEntryWithMedia(
                            draft,
                            checkNotNull(requestId),
                            jpegs.map(JpegBytes::bytes),
                            audio?.clip,
                        )
                    }
                }
                if (host.client !== activeClient) return@launch
                result.onSuccess { entry ->
                    host.mutableState.update { current ->
                        val entries = host.mergeEntries(current.entries, listOf(entry))
                        current.copy(
                            entries = entries,
                            photoRevision = if (entryId != null && photoEdit != EntryPhotoEdit.Keep) {
                                current.photoRevision + 1
                            } else {
                                current.photoRevision
                            },
                            statusMessage = R.string.entry_saved_message,
                        )
                    }
                    locationJob?.cancel()
                    resetAttempt()
                    setEditor(null)
                }.onFailure { failure ->
                    if (!host.rejectSession(activeClient, failure)) {
                        host.mutableState.value.editor?.let {
                            val message = saveErrorResource(host.errorKind(failure), isEditing = it.isEditing)
                            setEditor(
                                it.copy(
                                    isSaving = false,
                                    saveError = message,
                                    saveFailure = host.requestFailure(message, failure),
                                ),
                            )
                        }
                    }
                }
            } finally {
                if (host.client === activeClient && currentCoroutineContext().isActive) {
                    host.mutableState.update { it.copy(editor = it.editor?.copy(isSaving = false)) }
                    host.resumeRefreshAfterMutation()
                }
            }
        }
    }

    /** Restores the editor kept across process death from its offline draft, read on the storage dispatcher. */
    suspend fun restoreOfflineEditor(url: String) {
        val editor = host.mutableState.value.editor ?: return
        // The store is authoritative.
        // A stale SavedState snapshot must not resurrect a consumed draft.
        if (savedState.get<String>(EDITOR_BACKEND) != url ||
            savedState.get<String>(EDITOR_ACCOUNT) != host.mutableState.value.accountScope ||
            editor.entryId?.let(host.mutableState.value::hasPendingEdit) == true
        ) {
            closeEditor()
            return
        }
        val store = host.offlineStore ?: return
        val draft = host.storageResult { store.draft(editor.entryId) }.getOrElse {
            host.mutableState.update { it.copy(draftOpenError = R.string.offline_draft_read_failed) }
            null
        }
        // Another editor action or connection may have replaced the restored editor while the draft loaded.
        if (host.offlineStore !== store || host.mutableState.value.editor?.id != editor.id) return
        if (draft == null) {
            closeEditor()
        } else {
            setEditor(
                editor.copy(
                    originalEntry = host.mutableState.value.entries.find {
                        it.id == editor.entryId
                    },
                ).withLocalDraft(draft),
            )
        }
    }

    fun clearEditorState() {
        resetAttempt()
        setEditor(null)
    }

    fun closeEditor() {
        locationJob?.cancel()
        photoJob?.cancel()
        resetAttempt()
        setEditor(null)
    }

    fun setEditor(editor: EditorUiState?) {
        // Saved state carries editor identity and session hints, never fresh coordinates or photo bytes.
        if (editor == null) {
            savedState.remove<String>(EDITOR_BACKEND)
            savedState.remove<String>(EDITOR_ACCOUNT)
            savedState.remove<String>(EDITOR_ID)
            savedState.remove<Boolean>(EDITOR_LOCATION)
            savedState.remove<String>(EDITOR_ENTRY_ID)
            savedState.remove<String>(EDITOR_BASE_REVISION)
            savedState.remove<Boolean>(EDITOR_REMOVE_LOCATION)
            savedState.remove<String>(EDITOR_KEEP_PHOTOS)
            savedState.remove<Boolean>(EDITOR_HAS_LOCAL_PHOTO)
            savedState.remove<Boolean>(EDITOR_AWAITING_PHOTO)
            savedState.remove<String>(EDITOR_TAG_INPUT)
            savedState.remove<Long>(EDITOR_OBSERVED_AT)
            savedState.remove<Boolean>(EDITOR_REMOVE_AUDIO)
            savedState.remove<Boolean>(EDITOR_HAS_LOCAL_AUDIO)
        } else {
            if (host.offlineStore != null) {
                savedState[EDITOR_BACKEND] = host.resolvedUrl(host.mutableState.value.backendOverride)
                savedState[EDITOR_ACCOUNT] = host.mutableState.value.accountScope
            }
            savedState[EDITOR_ID] = editor.id
            savedState[EDITOR_LOCATION] = editor.wantsLocation
            savedState[EDITOR_ENTRY_ID] = editor.entryId
            savedState[EDITOR_BASE_REVISION] = editor.baseRevision?.toString()
            savedState[EDITOR_REMOVE_LOCATION] = editor.removeSavedLocation
            savedState[EDITOR_KEEP_PHOTOS] = editor.keepPhotoIds?.joinToString(PHOTO_ID_SEPARATOR)
            savedState[EDITOR_HAS_LOCAL_PHOTO] = editor.newPhotos.isNotEmpty() ||
                editor.photoAcquisition == PhotoAcquisition.Processing ||
                editor.photoError == R.string.photo_not_restored
            // The camera or picker result can arrive after the process restarts, so the restored editor must accept it.
            savedState[EDITOR_AWAITING_PHOTO] = editor.photoAcquisition == PhotoAcquisition.AwaitingResult
            // The local draft holds finished tags, so the saved state keeps only the tag being typed.
            savedState[EDITOR_TAG_INPUT] = editor.tagInput
            // The local draft has no observation time, so the saved state keeps a picked time across process death.
            savedState[EDITOR_OBSERVED_AT] = editor.observedAt?.toEpochMilli()
            savedState[EDITOR_REMOVE_AUDIO] = editor.removeSavedAudio
            // A recording is never kept across process death, so a restored editor says it was lost.
            savedState[EDITOR_HAS_LOCAL_AUDIO] = editor.newAudio != null ||
                editor.recording is AudioRecording.Recording ||
                editor.audioError == R.string.audio_not_restored
        }
        host.mutableState.update { it.copy(editor = editor?.let(::validated)) }
    }

    fun validated(editor: EditorUiState): EditorUiState = editor.copy(issues = validate(editor.draft()))

    private fun showEditor(entryId: String?, draft: LocalDraft?) {
        val current = host.mutableState.value
        val entry = entryId?.let { id -> current.entries.find { it.id == id } ?: return }
        host.mutableState.update { it.copy(draftOpenError = null) }
        resetAttempt()
        setEditor(
            EditorUiState(
                id = newId(),
                title = entry?.title.orEmpty(),
                note = entry?.note.orEmpty(),
                wantsLocation = entry == null && current.attachLocationByDefault,
                entryId = entryId,
                originalEntry = entry,
            ).withLocalDraft(draft),
        )
    }

    private fun persistDraft(editor: EditorUiState) {
        val store = host.offlineStore ?: return
        val previous = draftJob
        val draft = editor.localDraft()
        draftJob = host.connectionScope.launch {
            previous?.join()
            val current = host.mutableState.value.editor
            if (current?.id != editor.id || current.localDraft() != draft) return@launch
            val result = host.storageResult { store.saveDraft(draft) }
            host.mutableState.update { state ->
                val latest = state.editor
                if (latest?.id != editor.id) {
                    state
                } else {
                    state.copy(
                        editor = latest.copy(
                            draftError = if (result.isFailure) R.string.offline_draft_write_failed else null,
                        ),
                    )
                }
            }
        }
    }

    private fun finishOfflineDraft(discard: Boolean) {
        val store = host.offlineStore ?: return
        val editor = host.mutableState.value.editor ?: return
        if (editor.isSaving) return
        if (!discard && draftJob?.isCompleted != false && editor.draftError == null) {
            closeEditor()
            return
        }
        stopLocationCapture()
        photoJob?.cancel()
        val previous = draftJob
        setEditor(
            editor.copy(location = EditorLocation.Idle, photoAcquisition = PhotoAcquisition.Idle, isSaving = true),
        )
        host.connectionScope.launch {
            previous?.join()
            val result = when {
                discard -> host.storageResult { store.removeDraft(editor.entryId) }

                host.mutableState.value.editor?.draftError != null -> host.storageResult {
                    store.saveDraft(editor.localDraft())
                }

                else -> Result.success(Unit)
            }
            if (result.isSuccess) {
                closeEditor()
            } else {
                val error = if (discard) R.string.offline_draft_discard_failed else R.string.offline_draft_write_failed
                setEditor(
                    editor.copy(
                        isSaving = false,
                        draftError = error,
                        location = EditorLocation.Idle,
                        photoAcquisition = PhotoAcquisition.Idle,
                    ),
                )
            }
            host.continueOfflineWork()
        }
    }

    private fun enqueueSave(store: OfflineFieldlogStore, editor: EditorUiState) {
        // Generate once, before the first network call.
        // The durable payload owns this ID from here on.
        val save =
            PendingSave(
                newId(),
                editor.entryId,
                editor.draft(),
                editor.photoEdit(),
                editor.audioEdit(),
                editor.baseRevision,
            )
        stopLocationCapture()
        val previous = draftJob
        setEditor(checkNotNull(host.mutableState.value.editor).copy(isSaving = true, saveError = null))
        host.connectionScope.launch {
            previous?.join()
            val result = host.storageResult { store.enqueue(save) }
            result.onSuccess {
                host.mutableState.update { it.copy(pending = it.pending + save.summary()) }
                closeEditor()
                host.syncEngine?.resetBackoff()
                host.scheduleBackgroundSync()
                if (host.canRetryAutomatically()) host.requestSync()
            }.onFailure { failure ->
                val error = if (failure is OfflineException.QueueFull) {
                    R.string.offline_queue_full
                } else {
                    R.string.offline_enqueue_failed
                }
                host.mutableState.value.editor?.let { setEditor(it.copy(isSaving = false, saveError = error)) }
            }
            host.continueOfflineWork()
        }
    }

    private fun captureLocation(editor: EditorUiState) {
        setEditor(editor.copy(location = EditorLocation.Capturing))
        locationJob = host.connectionScope.launch {
            val result = cancellableResult {
                withTimeoutOrNull(LOCATION_TIMEOUT_MS) { locationProvider.currentLocation() } ?: EditorLocation.TimedOut
            }.getOrDefault(EditorLocation.Unavailable)
            val current = host.mutableState.value.editor ?: return@launch
            if (current.id == editor.id && current.location == EditorLocation.Capturing) {
                setEditor(current.copy(location = result, saveError = null))
            }
        }
    }

    /**
     * Adds each comma separated tag in [text], keeping the text after the last comma in the field unless [finished].
     * A rejected tag stays in the field with the text after it, so the author can fix it.
     */
    private fun EditorUiState.withTypedTags(text: String, finished: Boolean): EditorUiState {
        val parts = text.split(TAG_SEPARATOR)
        val complete = if (finished) parts else parts.dropLast(1)
        var edited = copy(tagIssue = null)
        for ((index, part) in complete.withIndex()) {
            edited = edited.withTag(part)
            if (edited.tagIssue != null) {
                return edited.copy(tagInput = parts.drop(index).joinToString(TAG_SEPARATOR).trimStart())
            }
        }
        val remainder = when {
            finished -> ""
            parts.size > 1 -> parts.last().trimStart()
            else -> text
        }
        return edited.copy(tagInput = remainder)
    }

    /** Adds [text] as a normalized tag, or records why it cannot be added. Blank text and repeats change nothing. */
    private fun EditorUiState.withTag(text: String): EditorUiState {
        if (text.isBlank()) return this
        val tag = normalizeTag(text) ?: return copy(tagIssue = DraftIssue.INVALID_TAG)
        return when {
            tag in tags -> this
            tags.size >= maxTags -> copy(tagIssue = DraftIssue.TOO_MANY_TAGS)
            else -> copy(tags = tags + tag, tagIssue = null)
        }
    }

    private fun editAudio(transform: (EditorUiState) -> EditorUiState) {
        val editor = host.mutableState.value.editor ?: return
        if (editor.isSaving || editor.recording != AudioRecording.Idle || editor.needsOriginalEntry) return
        editDraft { transform(it).copy(audioError = null) }
    }

    private fun editPhotos(transform: (EditorUiState) -> EditorUiState) {
        val editor = host.mutableState.value.editor ?: return
        if (editor.isSaving || editor.photoAcquisition != PhotoAcquisition.Idle || editor.needsOriginalEntry) return
        editDraft { transform(it).copy(photoError = null) }
    }

    private fun editDraft(transform: (EditorUiState) -> EditorUiState) {
        val editor = host.mutableState.value.editor ?: return
        if (editor.isSaving) return
        val edited = transform(editor).copy(saveError = null)
        setEditor(edited)
        if (editor.localDraft() != edited.localDraft()) persistDraft(edited)
    }

    private fun rememberAttempt(attempt: SaveAttempt) {
        lastAttempt = attempt
        savedState[HAS_ATTEMPTED] = true
        // Durable submissions live in the private queue, never in the system activity bundle.
    }

    private fun resetAttempt() {
        lastAttempt = null
        savedState.remove<Boolean>(HAS_ATTEMPTED)
    }

    companion object {
        private const val LOCATION_TIMEOUT_MS = 10_000L
        private const val EDITOR_BACKEND = "editorBackend"
        private const val EDITOR_ACCOUNT = "editorAccount"
        private const val EDITOR_ID = "editorId"
        private const val EDITOR_LOCATION = "editorWantsLocation"
        private const val EDITOR_ENTRY_ID = "editorEntryId"
        private const val EDITOR_BASE_REVISION = "editorBaseRevision"
        private const val EDITOR_REMOVE_LOCATION = "editorRemoveSavedLocation"
        private const val EDITOR_KEEP_PHOTOS = "editorKeepPhotoIds"
        private const val EDITOR_HAS_LOCAL_PHOTO = "editorHasLocalPhoto"
        private const val EDITOR_AWAITING_PHOTO = "editorAwaitingPhoto"
        private const val EDITOR_TAG_INPUT = "editorTagInput"
        private const val EDITOR_OBSERVED_AT = "editorObservedAtMillis"
        private const val EDITOR_REMOVE_AUDIO = "editorRemoveSavedAudio"
        private const val EDITOR_HAS_LOCAL_AUDIO = "editorHasLocalAudio"
        private const val HAS_ATTEMPTED = "editorHasAttempted"

        // Typing a comma ends a tag, and a stored tag never contains one.
        private const val TAG_SEPARATOR = ","

        // Photo IDs are UUIDs, so a comma never appears inside one.
        private const val PHOTO_ID_SEPARATOR = ","

        fun restoreFromSavedState(
            savedState: SavedStateHandle,
            validate: (EntryDraft) -> List<DraftIssue>,
        ): EditorUiState? = savedState.get<String>(EDITOR_ID)?.let { id ->
            EditorUiState(
                id = id,
                title = "",
                note = "",
                wantsLocation = savedState.get<Boolean>(EDITOR_LOCATION) ?: false,
                entryId = savedState.get<String>(EDITOR_ENTRY_ID),
                baseRevision = savedState.get<String>(EDITOR_BASE_REVISION)?.toULongOrNull(),
                removeSavedLocation = savedState.get<Boolean>(EDITOR_REMOVE_LOCATION) ?: false,
                keepPhotoIds = savedState.get<String>(EDITOR_KEEP_PHOTOS)?.let { ids ->
                    if (ids.isEmpty()) emptyList() else ids.split(PHOTO_ID_SEPARATOR)
                },
                photoError = if (savedState.get<Boolean>(EDITOR_HAS_LOCAL_PHOTO) == true) {
                    R.string.photo_not_restored
                } else {
                    null
                },
                photoAcquisition = if (savedState.get<Boolean>(EDITOR_AWAITING_PHOTO) == true) {
                    PhotoAcquisition.AwaitingResult
                } else {
                    PhotoAcquisition.Idle
                },
                tagInput = savedState.get<String>(EDITOR_TAG_INPUT).orEmpty(),
                observedAt = savedState.get<Long>(EDITOR_OBSERVED_AT)?.let(Instant::ofEpochMilli),
                removeSavedAudio = savedState.get<Boolean>(EDITOR_REMOVE_AUDIO) ?: false,
                audioError = if (savedState.get<Boolean>(EDITOR_HAS_LOCAL_AUDIO) == true) {
                    R.string.audio_not_restored
                } else {
                    null
                },
            ).let { it.copy(issues = validate(it.draft())) }
        }
    }
}

private fun EditorUiState.localDraft() = LocalDraft(
    entryId,
    title,
    note,
    removeSavedLocation,
    tags = tags,
    keepPhotoIds = keepPhotoIds,
    baseRevision = baseRevision,
    removeAudio = removeSavedAudio,
)

private fun EditorUiState.withLocalDraft(draft: LocalDraft?): EditorUiState = if (draft == null) {
    this
} else {
    copy(
        title = draft.title,
        note = draft.note,
        removeSavedLocation = draft.removeLocation,
        tags = draft.tags,
        keepPhotoIds = draft.keepPhotoIds,
        baseRevision = draft.baseRevision,
        removeSavedAudio = draft.removeAudio,
    )
}

/** Whether [this] editor can start a recording now. */
private val EditorUiState.canRecord: Boolean get() =
    !isSaving && !needsOriginalEntry && recording == AudioRecording.Idle

internal fun PendingSave.summary() = PendingSaveSummary(
    requestId,
    entryId,
    draft.title,
    hasPhoto = (photo as? EntryPhotoEdit.Change)?.add?.isNotEmpty() == true,
    isDelete = isDelete,
    hasAudio = audio is EntryAudioEdit.Replace,
)

private fun saveErrorResource(kind: ErrorKind?, isEditing: Boolean): Int = when (kind) {
    ErrorKind.INVALID -> R.string.save_rejected

    ErrorKind.RETRYABLE -> if (isEditing) R.string.edit_unconfirmed else R.string.save_unconfirmed

    ErrorKind.MISSING -> if (isEditing) R.string.edit_entry_missing else R.string.save_failed

    ErrorKind.STALE_REVISION -> R.string.edit_conflict

    ErrorKind.REQUEST_REUSED, ErrorKind.UNAUTHORIZED, ErrorKind.AUTHENTICATION, ErrorKind.FAILED, null ->
        R.string.save_failed
}
