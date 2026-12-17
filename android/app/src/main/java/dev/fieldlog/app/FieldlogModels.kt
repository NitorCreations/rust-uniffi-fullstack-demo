package dev.fieldlog.app

import android.content.Context
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import uniffi.fieldlog_core.AccountProfile
import uniffi.fieldlog_core.DraftIssue
import uniffi.fieldlog_core.EntryAudio
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryPhoto
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.EraseState
import uniffi.fieldlog_core.ErrorKind
import uniffi.fieldlog_core.FieldlogClient
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.PendingMetadata
import uniffi.fieldlog_core.nativeIssuer
import java.time.Instant

internal interface EntryClient : AutoCloseable {
    suspend fun listEntries(): List<LogEntry>
    suspend fun saveEntryWithMedia(
        draft: EntryDraft,
        requestId: String,
        jpegs: List<ByteArray>,
        audio: ByteArray?,
    ): LogEntry
    suspend fun updateEntryWithMedia(
        id: String,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        baseRevision: ULong?,
    ): LogEntry
    suspend fun entryPhoto(entryId: String, photoId: String): ByteArray
    suspend fun entryAudio(entryId: String, audioId: String): ByteArray
    suspend fun deleteEntry(id: String)
}

/** A backend client that can also restore deleted notes and delete its signed-in account. */
internal interface AccountClient : EntryClient {
    /** Brings back a note that [deleteEntry] deleted within the backend's undo window. */
    suspend fun restoreEntry(id: String): LogEntry

    suspend fun updateEntryWithRequest(
        id: String,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        baseRevision: ULong?,
        requestId: String,
    ): LogEntry

    /** Requires a fresh browser sign-in and returns the core's deletion and local cleanup result. */
    suspend fun eraseAccount(): EraseState
}

internal interface FieldlogPreferences {
    val backendOverride: String
    val attachLocationByDefault: Boolean
    val loadMapsByDefault: Boolean get() = true
    val appearance: AppAppearance get() = AppAppearance.System
    val authIssuer: String
    val authSignInRequired: Boolean

    /** Whether the user chose to continue without an account. */
    val localOnly: Boolean

    /** Whether a debug build uses the anonymous development backend when no issuer is set. */
    val developmentMode: Boolean

    val downloadTarget: Pair<String, String>? get() = null
    fun saveDownloadTarget(target: Pair<String, String>?) = Unit

    /** Opaque identity of the rejected account, never used to present cached content. */
    val expiredAccountScope: String

    /** Non-secret issuer of an in-flight durable browser sign-in so cold-start callbacks can resume it. */
    val pendingSignInIssuer: String get() = ""
    fun savePendingSignInIssuer(issuer: String): Boolean = true
    fun save(backendOverride: String, attachLocationByDefault: Boolean)
    fun saveLoadMapsByDefault(enabled: Boolean) = Unit
    fun saveAppearance(appearance: AppAppearance) = Unit
    fun saveAccount(issuer: String, signInRequired: Boolean): Boolean
    fun saveLocalOnly(enabled: Boolean): Boolean
    fun saveDevelopmentMode(enabled: Boolean): Boolean
    fun saveExpiredAccountScope(scope: String): Boolean
}

/** Which kind of data the notes screen shows. */
internal enum class AccountMode {
    /** First launch, or after signing out: show the welcome screen. */
    Welcome,

    /** Notes stay on this device in the local notebook. */
    Local,

    /** A signed-in account syncs with the backend. */
    SignedIn,

    /** The rejected account is locked. Reauthentication is required to open its store. */
    SessionExpired,

    /** No account: the debug development backend, or a configuration error. */
    Anonymous,
}

/**
 * The delete question for a note in this notebook.
 * Only the device-only notebook deletes for good at once, because a synced delete can be undone for a while.
 */
internal fun AccountMode.deleteConfirmation(): Int =
    if (this == AccountMode.Local) R.string.delete_local_entry_confirmation else R.string.delete_entry_confirmation

internal sealed interface AppDeployment {
    data object Development : AppDeployment
    data object InvalidRelease : AppDeployment
    data class Release(val apiBaseUrl: String, val issuer: String) : AppDeployment
}

internal class RustEntryClient(val nativeClient: FieldlogClient, private val offlineDirectory: String? = null) :
    AccountClient {
    override suspend fun listEntries() = nativeClient.listEntries()
    override suspend fun saveEntryWithMedia(
        draft: EntryDraft,
        requestId: String,
        jpegs: List<ByteArray>,
        audio: ByteArray?,
    ) = nativeClient.saveEntryWithMedia(draft, requestId, jpegs, audio)
    override suspend fun updateEntryWithMedia(
        id: String,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        baseRevision: ULong?,
    ) = nativeClient.updateEntryWithMedia(id, draft, photo, audio, baseRevision)
    override suspend fun updateEntryWithRequest(
        id: String,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        baseRevision: ULong?,
        requestId: String,
    ) = nativeClient.updateEntryWithRequest(id, draft, photo, audio, baseRevision, requestId)
    override suspend fun entryPhoto(entryId: String, photoId: String) = nativeClient.entryPhoto(entryId, photoId)
    override suspend fun entryAudio(entryId: String, audioId: String) = nativeClient.entryAudio(entryId, audioId)
    override suspend fun deleteEntry(id: String) = nativeClient.deleteEntry(id)
    override suspend fun restoreEntry(id: String) = nativeClient.restoreEntry(id)
    override suspend fun eraseAccount() = nativeClient.eraseAccount(checkNotNull(offlineDirectory))
    override fun close() = nativeClient.close()
}

internal class AndroidFieldlogPreferences(context: Context) : FieldlogPreferences {
    private val store = context.getSharedPreferences("fieldlog", Context.MODE_PRIVATE)
    override val backendOverride: String get() = store.getString("backendURL", "").orEmpty()
    override val attachLocationByDefault: Boolean get() = store.getBoolean("attachLocationByDefault", false)
    override val loadMapsByDefault: Boolean get() = store.getBoolean("loadMapsByDefault", true)
    override val appearance: AppAppearance get() = AppAppearance.fromStored(store.getString("appearance", null))
    override val authIssuer: String get() = store.getString("authIssuer", nativeIssuer()).orEmpty()
    override val authSignInRequired: Boolean get() = store.getBoolean("authSignInRequired", false)
    override val localOnly: Boolean get() = store.getBoolean("localOnly", false)
    override val developmentMode: Boolean get() = store.getBoolean("developmentMode", false)
    override val downloadTarget: Pair<String, String>? get() {
        val backend = store.getString("downloadBackend", null) ?: return null
        return backend to (store.getString("downloadScope", null) ?: return null)
    }
    override fun saveDownloadTarget(target: Pair<String, String>?) {
        store.edit().putString("downloadBackend", target?.first).putString("downloadScope", target?.second).apply()
    }
    override val expiredAccountScope: String get() = store.getString("expiredAccountScope", "").orEmpty()
    override val pendingSignInIssuer: String get() = store.getString("pendingSignInIssuer", "").orEmpty()

    override fun savePendingSignInIssuer(issuer: String): Boolean =
        store.edit().putString("pendingSignInIssuer", issuer).commit()

    override fun save(backendOverride: String, attachLocationByDefault: Boolean) {
        store.edit()
            .putString("backendURL", backendOverride)
            .putBoolean("attachLocationByDefault", attachLocationByDefault)
            .apply()
    }

    override fun saveLoadMapsByDefault(enabled: Boolean) {
        store.edit().putBoolean("loadMapsByDefault", enabled).apply()
    }

    override fun saveAppearance(appearance: AppAppearance) {
        store.edit().putString("appearance", appearance.storedValue).apply()
    }

    override fun saveAccount(issuer: String, signInRequired: Boolean): Boolean = store.edit()
        .putString("authIssuer", issuer)
        .putBoolean("authSignInRequired", signInRequired)
        .commit()

    override fun saveLocalOnly(enabled: Boolean): Boolean = store.edit().putBoolean("localOnly", enabled).commit()

    override fun saveDevelopmentMode(enabled: Boolean): Boolean =
        store.edit().putBoolean("developmentMode", enabled).commit()

    override fun saveExpiredAccountScope(scope: String): Boolean =
        store.edit().putString("expiredAccountScope", scope).commit()
}

/**
 * One queued save as the pending list shows it, with the queue time when the request ID records one.
 * [isDelete] marks a queued delete of the note [entryId],
 * which the list shows by its title and never opens for editing.
 */
internal data class PendingSaveSummary(
    val requestId: String,
    val entryId: String?,
    val title: String,
    val queuedAt: Instant? = null,
    val hasPhoto: Boolean = false,
    val isDelete: Boolean = false,
    val hasAudio: Boolean = false,
)

internal fun PendingMetadata.summary() =
    PendingSaveSummary(requestId, entryId, title, queuedAt, hasPhoto, isDelete, hasAudio)

/** Whether the entry has at least one photo. */
internal val LogEntry.hasPhoto: Boolean get() = photos.isNotEmpty()

internal data class TransferDestination(val backend: String, val scope: String)

/** A synced note that was just deleted, which the list offers to restore. */
internal data class DeletedNote(val id: String, val title: String)

internal data class FieldlogUiState(
    val canRemoveDownloads: Boolean = false,
    val entries: List<LogEntry> = emptyList(),
    val hasLoadedEntries: Boolean = false,
    val isRefreshing: Boolean = false,
    val refreshError: Int? = null,
    val refreshFailure: RequestFailure? = null,
    val deletingId: String? = null,
    val deleteError: Int? = null,
    val deleteFailure: RequestFailure? = null,
    val undoDeletion: DeletedNote? = null,
    val isRestoring: Boolean = false,
    val editor: EditorUiState? = null,
    val photoRevision: Int = 0,
    val backendOverride: String = "",
    val attachLocationByDefault: Boolean = false,
    val loadMapsByDefault: Boolean = true,
    val statusMessage: Int? = null,
    val authIssuer: String = "",
    val accountScope: String? = null,
    val accountMode: AccountMode = AccountMode.Anonymous,
    val checkingErasure: Boolean = false,
    val erasure: EraseState? = null,
    val accountProfile: AccountProfile? = null,
    val accountManagementUrl: String? = null,
    val movedNotes: Int = 0,
    val transferDestination: TransferDestination? = null,
    val hasDeviceNotes: Boolean = false,
    val isTransferring: Boolean = false,
    val transferError: Int? = null,
    val isSignedIn: Boolean = false,
    val isConnecting: Boolean = false,
    val isAccountBusy: Boolean = false,
    val accountError: Int? = null,
    val isBackendConfigured: Boolean = false,
    val offlineEnabled: Boolean = false,
    val pending: List<PendingSaveSummary> = emptyList(),
    val conflicts: Map<String, PendingSaveSummary> = emptyMap(),
    val conflictServerEntries: Map<String, LogEntry?> = emptyMap(),
    val isSyncing: Boolean = false,
    val isDiscardingPending: Boolean = false,
    val isResolvingConflict: Boolean = false,
    val syncError: Int? = null,
    val syncFailure: RequestFailure? = null,
    val cacheError: Int? = null,
    val draftOpenError: Int? = null,
) {
    val isMutating: Boolean get() =
        deletingId != null || isRestoring || editor?.isSaving == true || isSyncing || isDiscardingPending ||
            isResolvingConflict || isTransferring
    fun hasPendingEdit(id: String): Boolean = pending.any { it.entryId == id }

    /** Notes with a queued delete, which stay hidden from the list until the delete syncs or is undone by review. */
    val pendingDeleteIds: Set<String> get() = pending.mapNotNullTo(mutableSetOf()) {
        it.entryId?.takeIf { _ -> it.isDelete }
    }
}

internal enum class PhotoAcquisition { Idle, AwaitingResult, Processing }

/** Where the editor is in recording a clip. */
internal sealed interface AudioRecording {
    data object Idle : AudioRecording

    data object RequestingPermission : AudioRecording

    /** Recording since [startedAtMillis] on the device's elapsed realtime clock. */
    data class Recording(val startedAtMillis: Long) : AudioRecording
}

/** A recording the core accepted, compared by content so editor states that hold the same clip are equal. */
internal class RecordedAudio(val clip: ByteArray, val durationMs: UInt) {
    override fun equals(other: Any?): Boolean =
        other is RecordedAudio && durationMs == other.durationMs && clip.contentEquals(other.clip)

    override fun hashCode(): Int = 31 * clip.contentHashCode() + durationMs.hashCode()
}

/** Normalized JPEG bytes compared by content, so editor states that hold the same photo are equal. */
internal class JpegBytes(val bytes: ByteArray) {
    /** Hashing megabytes of JPEG once is enough, because the bytes are never changed after they are prepared. */
    private val contentHash by lazy(LazyThreadSafetyMode.PUBLICATION) { bytes.contentHashCode() }

    override fun equals(other: Any?): Boolean =
        this === other || (other is JpegBytes && bytes.contentEquals(other.bytes))

    override fun hashCode(): Int = contentHash
}

/**
 * The open note editor.
 * [keepPhotoIds] lists the saved photos to keep in display order, or is null to leave them unchanged.
 * [newPhotos] holds prepared JPEGs that the save appends after the kept saved photos.
 * [tags] holds normalized tags in the author's order, and [tagInput] the tag being typed.
 * [tagIssue] explains why the last typed tag was not added.
 * [observedAt] is the observation time the author picked, or null to keep the default time.
 * A new note then uses its request time, and an edit keeps the note's stored time.
 * [newAudio] holds a recording that replaces any saved clip, and [removeSavedAudio] drops the saved clip without one.
 */
internal data class EditorUiState(
    val id: String,
    val title: String = "",
    val note: String = "",
    val wantsLocation: Boolean,
    val location: EditorLocation = EditorLocation.Idle,
    val entryId: String? = null,
    val originalEntry: LogEntry? = null,
    val baseRevision: ULong? = originalEntry?.revision,
    val removeSavedLocation: Boolean = false,
    val keepPhotoIds: List<String>? = null,
    val newPhotos: List<JpegBytes> = emptyList(),
    val tags: List<String> = originalEntry?.tags.orEmpty(),
    val tagInput: String = "",
    val tagIssue: DraftIssue? = null,
    val observedAt: Instant? = null,
    val photoAcquisition: PhotoAcquisition = PhotoAcquisition.Idle,
    val photoError: Int? = null,
    val issues: List<DraftIssue> = emptyList(),
    val isSaving: Boolean = false,
    val saveError: Int? = null,
    val saveFailure: RequestFailure? = null,
    val draftError: Int? = null,
    val removeSavedAudio: Boolean = false,
    val newAudio: RecordedAudio? = null,
    val recording: AudioRecording = AudioRecording.Idle,
    val audioError: Int? = null,
) {
    val newPhotoJpegs: List<ByteArray> get() = newPhotos.map(JpegBytes::bytes)

    /** The saved photos the note keeps, in display order, ignoring kept IDs the note no longer has. */
    val keptSavedPhotos: List<EntryPhoto> get() {
        val saved = originalEntry?.photos.orEmpty()
        return keepPhotoIds?.mapNotNull { id -> saved.find { it.id == id } } ?: saved
    }

    /** How many photos the note holds after saving, kept saved photos and new ones together. */
    val photoCount: Int get() = keptSavedPhotos.size + newPhotos.size

    val isEditing: Boolean get() = entryId != null
    val needsOriginalEntry: Boolean get() = isEditing && originalEntry == null
    val canSave: Boolean get() = !isSaving && !needsOriginalEntry && (!isEditing || baseRevision != null) &&
        issues.isEmpty() && photoAcquisition == PhotoAcquisition.Idle && recording == AudioRecording.Idle

    /** The saved clip the note keeps, or null once it is removed or replaced. */
    val keptSavedAudio: EntryAudio? get() = originalEntry?.audio?.takeUnless { removeSavedAudio || newAudio != null }

    /** Replaces the clip with a new recording, removes the saved clip, or keeps the note's clip as it is. */
    fun audioEdit(): EntryAudioEdit = when {
        newAudio != null -> EntryAudioEdit.Replace(newAudio.clip)
        removeSavedAudio && originalEntry?.audio != null -> EntryAudioEdit.Remove
        else -> EntryAudioEdit.Keep
    }

    /** Keeps the saved photos when nothing changed, otherwise lists the kept saved photos and the new JPEGs. */
    fun photoEdit(): EntryPhotoEdit = if (keepPhotoIds == null && newPhotos.isEmpty()) {
        EntryPhotoEdit.Keep
    } else {
        EntryPhotoEdit.Change(keptSavedPhotos.map(EntryPhoto::id), newPhotoJpegs)
    }

    fun draft() = EntryDraft(
        title,
        note.ifEmpty { null },
        (location as? EditorLocation.Attached)?.fix ?: originalEntry?.location?.takeUnless { removeSavedLocation },
        observedAt = observedAt,
        tags = tags,
    )
}

/** Shared connection and state boundary used by the account, editor, and sync controllers. */
internal interface FieldlogSessionHost {
    val viewModelScope: CoroutineScope
    val connectionScope: CoroutineScope
    val storageDispatcher: CoroutineDispatcher
    val mutableState: MutableStateFlow<FieldlogUiState>
    var client: EntryClient?
    var offlineStore: OfflineFieldlogStore?
    var syncEngine: FieldlogSyncEngine?
    var authSession: AccountSession?

    fun resolvedUrl(backendOverride: String): String
    suspend fun <T> storageResult(block: () -> T): Result<T>
    suspend fun cacheConfirmed(store: OfflineFieldlogStore?, entries: List<LogEntry>): Int?
    fun initializeConnection()
    fun connect(url: String, local: Boolean = false): Int?
    fun stopForAccount(
        error: Int,
        keepSession: AccountSession? = null,
        keepClient: EntryClient? = null,
        keepStore: OfflineFieldlogStore? = null,
    )
    fun startConnectionWork()
    fun refresh()
    fun pauseRefreshForMutation()
    fun resumeRefreshAfterMutation()
    fun markRefreshAfterMutation()
    fun continueOfflineWork()
    fun requestSync(request: SyncRequest = SyncRequest.Automatic)
    fun scheduleBackgroundSync(delaySeconds: Long = 0L)
    fun canRetryAutomatically(): Boolean
    fun rejectSession(active: EntryClient, failure: Throwable): Boolean
    fun isDraftSaving(): Boolean

    /** The core's classification of [error], or null when it is not an error from a client call. */
    fun errorKind(error: Throwable): ErrorKind?

    /** The support details of [error] for the [message] it is shown with, when the Rust core returned it. */
    fun requestFailure(message: Int, error: Throwable): RequestFailure?

    /** Replaces or adds [saved] notes, drops [removedIds], and returns the list in the core's newest-first order. */
    fun mergeEntries(
        entries: List<LogEntry>,
        saved: List<LogEntry>,
        removedIds: List<String> = emptyList(),
    ): List<LogEntry>
    fun resumeTransfer()
}
