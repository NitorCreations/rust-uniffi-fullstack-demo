package dev.fieldlog.app

import android.content.Context
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.LocalNotebook
import uniffi.fieldlog_core.OfflineException
import uniffi.fieldlog_core.OfflineStore

/** Device-only notes used without an account. */
internal interface LocalNotes {
    /** Opens the notebook as the client for local-only mode. */
    fun createClient(): LocalEntryClient

    /** Opens the draft and queue store for local-only mode, separate from every account store. */
    fun createStore(): OfflineFieldlogStore
}

/** A client backed by the device-only notebook. */
internal interface LocalEntryClient : EntryClient {
    /** Authorizes a new transfer to this store and queues as many saved notes as fit. */
    fun confirmTransfer(store: OfflineFieldlogStore): Int

    /** Resumes only notes previously confirmed for this destination. */
    fun moveTo(store: OfflineFieldlogStore): Int

    /** Releases notes still waiting to move to this destination, so another account can take them. */
    fun releaseTransfer(store: OfflineFieldlogStore)
}

/** Keeps local notes in the private no-backup directory, apart from the account-scoped offline stores. */
internal class AndroidLocalNotes(context: Context) : LocalNotes {
    private val directory = context.applicationContext.noBackupFilesDir.resolve("local").absolutePath

    override fun createClient(): LocalEntryClient = RustLocalEntryClient(LocalNotebook(directory))

    override fun createStore(): OfflineFieldlogStore = RustOfflineFieldlogStore(OfflineStore.newLocal(directory))
}

internal class RustLocalEntryClient(val nativeNotebook: LocalNotebook) : LocalEntryClient {
    override suspend fun listEntries() = withContext(Dispatchers.IO) { nativeNotebook.listEntries() }
    override suspend fun saveEntryWithMedia(
        draft: EntryDraft,
        requestId: String,
        jpegs: List<ByteArray>,
        audio: ByteArray?,
    ) = withContext(Dispatchers.IO) { nativeNotebook.saveEntryWithMedia(draft, requestId, jpegs, audio) }
    override suspend fun updateEntryWithMedia(
        id: String,
        draft: EntryDraft,
        photo: EntryPhotoEdit,
        audio: EntryAudioEdit,
        baseRevision: ULong?,
    ) = withContext(Dispatchers.IO) { nativeNotebook.updateEntryWithMedia(id, draft, photo, audio, baseRevision) }
    override suspend fun entryPhoto(entryId: String, photoId: String) =
        withContext(Dispatchers.IO) { nativeNotebook.entryPhoto(entryId, photoId) }
    override suspend fun entryAudio(entryId: String, audioId: String) =
        withContext(Dispatchers.IO) { nativeNotebook.entryAudio(entryId, audioId) }
    override suspend fun deleteEntry(id: String) = withContext(Dispatchers.IO) { nativeNotebook.deleteEntry(id) }
    override fun confirmTransfer(store: OfflineFieldlogStore): Int {
        val native = (store as? RustOfflineFieldlogStore)?.store ?: throw OfflineException.Storage()
        return nativeNotebook.confirmTransfer(native).toInt()
    }
    override fun moveTo(store: OfflineFieldlogStore): Int {
        val native = (store as? RustOfflineFieldlogStore)?.store ?: throw OfflineException.Storage()
        return nativeNotebook.moveTo(native).toInt()
    }
    override fun releaseTransfer(store: OfflineFieldlogStore) {
        val native = (store as? RustOfflineFieldlogStore)?.store ?: throw OfflineException.Storage()
        nativeNotebook.releaseTransfer(native)
    }
    override fun close() = nativeNotebook.close()
}
