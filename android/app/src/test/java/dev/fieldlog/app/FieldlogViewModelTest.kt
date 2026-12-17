package dev.fieldlog.app

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestCoroutineScheduler
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.withContext
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import uniffi.fieldlog_core.AccountProfile
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.DraftIssue
import uniffi.fieldlog_core.EntryAudio
import uniffi.fieldlog_core.EntryAudioCheck
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryLocation
import uniffi.fieldlog_core.EntryPhoto
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.EraseException
import uniffi.fieldlog_core.EraseState
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.LocalDraft
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.OfflineException
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.SyncException
import uniffi.fieldlog_core.SyncSnapshot
import java.time.Instant
import java.util.UUID

@OptIn(ExperimentalCoroutinesApi::class)
class FieldlogViewModelTest {
    private val dispatcher = StandardTestDispatcher()
    private var nextId = 0

    @Before
    fun setUp() = Dispatchers.setMain(dispatcher)

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun launchOpensTheStoreAndRestoresTheEditorOnlyOnTheStorageDispatcher() = runTest {
        val storage = StandardTestDispatcher(TestCoroutineScheduler())
        val cached = entry("cached")
        val store = FakeOfflineStore().apply {
            cacheEntries(listOf(cached))
            saveDraft(LocalDraft(null, "Restored draft", "", false))
        }
        var storesOpened = 0
        val savedState = SavedStateHandle(
            mapOf(
                "editorId" to "restored",
                "editorBackend" to BuildConfig.API_BASE_URL,
                "editorWantsLocation" to false,
            ),
        )
        val model = FieldlogViewModel(
            savedState,
            FakePreferences(),
            createClient = { offlineClient() },
            locationProvider = CurrentLocationProvider { EditorLocation.Unavailable },
            validate = { emptyList() },
            newId = { "request-${++nextId}" },
            createOfflineStore = {
                storesOpened++
                store
            },
            storageDispatcher = storage,
            createSyncEngine = { c, s -> FakeSyncEngine(c, s, { emptyList() }, { "request-${++nextId}" }) },
            merge = ::mergeEntriesForTests,
            classify = ::errorKindForTests,
            describe = ::errorReportForTests,
        )

        runCurrent()
        assertEquals(0, storesOpened)
        assertTrue(model.state.value.isConnecting)
        assertTrue(model.state.value.entries.isEmpty())

        repeat(3) {
            storage.scheduler.runCurrent()
            runCurrent()
        }
        assertEquals(1, storesOpened)
        assertEquals(listOf(cached), model.state.value.entries)
        assertFalse(model.state.value.isConnecting)
        assertEquals("Restored draft", model.state.value.editor?.title)
    }

    @Test
    fun oldReadsCannotHideCreatedEntriesOrRestoreDeletedEntries() = runTest {
        val client = FakeClient()
        val existing = entry("existing")
        client.entries = listOf(existing)
        val model = model(client)
        runCurrent()
        assertEquals(listOf(existing), model.state.value.entries)

        val beforeSave = CompletableDeferred<List<LogEntry>>()
        client.oldRead = beforeSave
        model.refresh()
        runCurrent()
        client.oldRead = null
        model.openEditor()
        runCurrent()
        model.changeTitle("New note")
        model.saveEntry()
        runCurrent()
        val created = model.state.value.entries.single { it.id != existing.id }
        beforeSave.complete(listOf(existing))
        runCurrent()
        assertEquals(setOf(created, existing), model.state.value.entries.toSet())

        val beforeDelete = CompletableDeferred<List<LogEntry>>()
        client.oldRead = beforeDelete
        model.refresh()
        runCurrent()
        client.oldRead = null
        model.deleteEntry(existing.id)
        runCurrent()
        beforeDelete.complete(listOf(created, existing))
        runCurrent()
        assertEquals(listOf(created), model.state.value.entries)
        assertNull(model.state.value.refreshError)
    }

    @Test
    fun deletingOffersUndoThatRestoresTheNoteAndItsCache() = runTest {
        val existing = entry("existing")
        val kept = entry("kept")
        val client = FakeClient().apply { entries = listOf(existing, kept) }
        val store = FakeOfflineStore()
        val model = model(client, store = store)
        runCurrent()

        model.deleteEntry(existing.id)
        runCurrent()
        assertEquals(DeletedNote(existing.id, existing.title), model.state.value.undoDeletion)
        assertEquals(listOf(kept.id), model.state.value.entries.map { it.id })

        model.undoDelete()
        runCurrent()
        assertNull(model.state.value.undoDeletion)
        assertEquals(setOf(existing.id, kept.id), model.state.value.entries.map { it.id }.toSet())
        assertEquals(existing.revision + 1u, model.state.value.entries.single { it.id == existing.id }.revision)
        assertTrue(store.cachedEntries().any { it.id == existing.id })
        assertEquals(R.string.entry_restored_message, model.state.value.statusMessage)

        // A second undo has nothing to restore, and a dismissed one is forgotten.
        model.undoDelete()
        runCurrent()
        assertEquals(1, client.deletes.size)
        model.deleteEntry(kept.id)
        runCurrent()
        model.clearUndoDeletion()
        assertNull(model.state.value.undoDeletion)
    }

    @Test
    fun aRefreshStartedBeforeAnUndoCannotHideTheRestoredNote() = runTest {
        val existing = entry("existing")
        val client = FakeClient().apply { entries = listOf(existing) }
        val model = model(client)
        runCurrent()
        model.deleteEntry(existing.id)
        runCurrent()

        val beforeUndo = CompletableDeferred<List<LogEntry>>()
        client.oldRead = beforeUndo
        model.refresh()
        runCurrent()
        client.oldRead = null
        model.undoDelete()
        runCurrent()
        beforeUndo.complete(emptyList())
        runCurrent()
        assertEquals(listOf(existing.id), model.state.value.entries.map { it.id })
        assertFalse(model.state.value.isMutating)
    }

    @Test
    fun anUndoIsKeptWhileAnotherWriteIsRunning() = runTest {
        val existing = entry("existing")
        val client = FakeClient().apply { entries = listOf(existing) }
        val model = model(client)
        runCurrent()
        model.deleteEntry(existing.id)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("New note")
        val saving = CompletableDeferred<Unit>()
        client.beforeSave = { saving.await() }
        model.saveEntry()
        runCurrent()
        assertTrue(model.state.value.isMutating)

        model.undoDelete()
        runCurrent()
        assertEquals(DeletedNote(existing.id, existing.title), model.state.value.undoDeletion)
        assertEquals(1, client.trash.size)

        saving.complete(Unit)
        runCurrent()
        model.undoDelete()
        runCurrent()
        assertTrue(model.state.value.entries.any { it.id == existing.id })
    }

    @Test
    fun aQueueThatCannotBeReadWhileConnectingIsReported() = runTest {
        val client = FakeClient().apply { oldRead = CompletableDeferred() }
        val model = model(
            client,
            store = FakeOfflineStore(),
            wrapEngine = { engine ->
                object : FieldlogSyncEngine by engine {
                    override fun snapshot(): SyncSnapshot = throw SyncException.Storage()
                }
            },
        )
        runCurrent()
        assertTrue(model.state.value.offlineEnabled)
        assertEquals(R.string.offline_queue_failed, model.state.value.cacheError)
    }

    @Test
    fun anUndoThatComesTooLateReportsIt() = runTest {
        val existing = entry("existing")
        val client = FakeClient().apply { entries = listOf(existing) }
        val model = model(client)
        runCurrent()
        model.deleteEntry(existing.id)
        runCurrent()
        client.trash = emptyList()

        model.undoDelete()
        runCurrent()
        assertNull(model.state.value.undoDeletion)
        assertEquals(emptyList<LogEntry>(), model.state.value.entries)
        assertEquals(R.string.restore_failed, model.state.value.statusMessage)
    }

    @Test
    fun deletingKeepsNotesThatSyncCachedAfterTheListLoaded() = runTest {
        val existing = entry("existing")
        val client = FakeClient().apply { entries = listOf(existing) }
        val store = FakeOfflineStore()
        val model = model(client, store = store)
        runCurrent()
        val synced = entry("synced elsewhere")
        store.mergeCachedEntries(listOf(synced), emptyList())

        model.deleteEntry(existing.id)
        runCurrent()
        assertEquals(listOf(synced), store.cachedEntries())
        assertNull(model.state.value.cacheError)
    }

    @Test
    fun failedRequestsKeepTheReportOfTheErrorOnScreen() = runTest {
        val failure = FieldlogException.Server(500u, "database error", "0f6c1a52-aaaa")
        val client = FakeClient().apply {
            entries = listOf(entry("saved"))
            beforeList = { throw failure }
            beforeDelete = { throw failure }
            beforeSave = { throw failure }
        }
        val model = model(client)
        runCurrent()
        val refreshError = checkNotNull(model.state.value.refreshError)
        assertEquals("0f6c1a52-aaaa", model.state.value.refreshFailure.reportFor(refreshError)?.requestId)

        client.beforeList = {}
        model.refresh()
        runCurrent()
        assertNull(model.state.value.refreshError)
        model.deleteEntry("saved")
        runCurrent()
        val deleteError = checkNotNull(model.state.value.deleteError)
        assertEquals("0f6c1a52-aaaa", model.state.value.deleteFailure.reportFor(deleteError)?.requestId)

        model.openEditor()
        model.changeTitle("New note")
        model.saveEntry()
        runCurrent()
        val editor = checkNotNull(model.state.value.editor)
        val saveError = checkNotNull(editor.saveError)
        assertEquals("0f6c1a52-aaaa", editor.saveFailure.reportFor(saveError)?.requestId)
    }

    @Test
    fun ambiguousSaveKeepsDraftAndReusesRequestIdOnlyForSamePayload() = runTest {
        val client = FakeClient()
        val savedState = SavedStateHandle()
        val response = CompletableDeferred<Unit>()
        client.beforeSave = { response.await() }
        val model = model(client, savedState = savedState)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Field note")
        model.changeNote("First draft")
        model.saveEntry()
        model.saveEntry()
        model.dismissEditor()
        runCurrent()
        assertEquals(1, client.saves.size)
        assertTrue(model.state.value.editor?.isSaving == true)
        response.completeExceptionally(FieldlogException.Network("response lost"))
        runCurrent()
        assertEquals(R.string.save_unconfirmed, model.state.value.editor?.saveError)
        assertEquals("First draft", model.state.value.editor?.note)

        assertFalse(savedState.snapshot().values.contains("First draft"))
        val restored = model
        restored.saveEntry()
        runCurrent()
        assertEquals(client.saves[0], client.saves[1])
        restored.changeNote("Changed draft")
        restored.saveEntry()
        runCurrent()
        assertNotEquals(client.saves[1].second, client.saves[2].second)
        assertEquals("Changed draft", client.saves[2].first.note)

        restored.dismissEditor()
        restored.openEditor()
        runCurrent()
        restored.changeTitle("Field note")
        restored.changeNote("Changed draft")
        restored.saveEntry()
        runCurrent()
        assertNotEquals(client.saves[2].second, client.saves[3].second)
    }

    @Test
    fun photoRetryUsesByteEqualityAndDoesNotRestoreARequestIdWithoutItsPhoto() = runTest {
        val client = FakeClient().apply { beforeSave = { throw FieldlogException.Network("response lost") } }
        val savedState = SavedStateHandle()
        val model = model(client, savedState = savedState)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Photo note")
        model.changeNote("Keep this text")
        val first = byteArrayOf(1, 2, 3)
        model.selectPhoto(first)
        runCurrent()
        model.saveEntry()
        runCurrent()
        assertEquals(R.string.save_unconfirmed, model.state.value.editor?.saveError)
        assertArrayEquals(first, model.state.value.editor?.newPhotoJpegs?.single())
        assertArrayEquals(first, client.savePhotos.single().single())

        model.removeNewPhoto(0)
        model.selectPhoto(first.copyOf())
        runCurrent()
        model.saveEntry()
        runCurrent()
        assertEquals(client.saves[0].second, client.saves[1].second)
        model.removeNewPhoto(0)
        model.selectPhoto(byteArrayOf(1, 2, 4))
        runCurrent()
        model.saveEntry()
        runCurrent()
        assertNotEquals(client.saves[1].second, client.saves[2].second)

        val snapshot = savedState.snapshot()
        assertTrue(snapshot.values.all { it == null || it is String || it is Boolean })
        val restored = model(client, savedState = SavedStateHandle(snapshot))
        runCurrent()
        assertFalse(snapshot.values.contains("Keep this text"))
        assertEquals("", restored.state.value.editor?.note)
        restored.changeTitle("Photo note")
        assertTrue(restored.state.value.editor?.newPhotos.orEmpty().isEmpty())
        assertEquals(R.string.photo_not_restored, restored.state.value.editor?.photoError)
        restored.saveEntry()
        runCurrent()
        assertTrue(client.savePhotos.last().isEmpty())
        assertNotEquals(client.saves[0].second, client.saves.last().second)
        assertNotEquals(client.saves[2].second, client.saves.last().second)
    }

    @Test
    fun aCameraResultDeliveredAfterProcessDeathAttachesToTheRestoredEditor() = runTest {
        val client = FakeClient()
        val savedState = SavedStateHandle()
        val model = model(client, savedState = savedState)
        runCurrent()
        model.openEditor()
        runCurrent()
        val editorId = checkNotNull(model.state.value.editor).id
        assertTrue(model.beginPhotoSelection(editorId))

        val restored = model(client, savedState = SavedStateHandle(savedState.snapshot()))
        assertEquals(PhotoAcquisition.AwaitingResult, restored.state.value.editor?.photoAcquisition)
        assertNull(restored.state.value.editor?.photoError)
        val jpeg = byteArrayOf(4, 5, 6)
        var cleaned = false
        restored.finishPhotoSelection(editorId, cleanup = { cleaned = true }) { jpeg }
        runCurrent()
        assertArrayEquals(jpeg, restored.state.value.editor?.newPhotoJpegs?.single())
        assertEquals(PhotoAcquisition.Idle, restored.state.value.editor?.photoAcquisition)
        assertTrue(cleaned)
    }

    @Test
    fun photoFailuresAndLateResultsDoNotChangeTheDraft() = runTest {
        val client = FakeClient()
        val model = model(client)
        val jpeg = byteArrayOf(1, 2, 3)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Draft")
        model.selectPhoto(jpeg)
        runCurrent()
        val editorId = checkNotNull(model.state.value.editor).id
        assertTrue(model.beginPhotoSelection(editorId))
        model.saveEntry()
        assertFalse(checkNotNull(model.state.value.editor).canSave)
        model.finishPhotoSelection(editorId) { error("unreadable image") }
        runCurrent()
        assertEquals(R.string.photo_processing_failed, model.state.value.editor?.photoError)
        assertArrayEquals(jpeg, model.state.value.editor?.newPhotoJpegs?.single())
        assertEquals("Draft", model.state.value.editor?.title)
        assertTrue(client.saves.isEmpty())

        assertTrue(model.beginPhotoSelection(editorId))
        // Picker cancelled.
        model.finishPhotoSelection(editorId)
        assertArrayEquals(jpeg, model.state.value.editor?.newPhotoJpegs?.single())
        assertTrue(model.beginPhotoSelection(editorId))
        model.dismissEditor()
        model.openEditor()
        runCurrent()
        var cleaned = false
        model.finishPhotoSelection(editorId, cleanup = { cleaned = true }) { error("Must not load a stale result") }
        runCurrent()
        assertTrue(cleaned)
        assertTrue(model.state.value.editor?.newPhotos.orEmpty().isEmpty())

        val currentId = checkNotNull(model.state.value.editor).id
        assertTrue(model.beginPhotoSelection(currentId))
        var cancelled = false
        cleaned = false
        model.finishPhotoSelection(currentId, cleanup = { cleaned = true }) {
            try {
                awaitCancellation()
            } finally {
                cancelled = true
            }
        }
        runCurrent()
        model.dismissEditor()
        runCurrent()
        assertTrue(cancelled)
        assertTrue(cleaned)
    }

    @Test
    fun editKeepsReplacesAndRemovesSavedPhotoWithoutEagerDownloads() = runTest {
        val existing = entry("existing").copy(photos = listOf(PHOTO))
        val original = byteArrayOf(1)
        val replacement = byteArrayOf(2)
        val client = FakeClient().apply {
            entries = listOf(existing)
            readPhoto = { original }
        }
        val model = model(client)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.changeNote("No photo changes")
        model.saveEntry()
        runCurrent()
        assertEquals(EntryPhotoEdit.Keep, client.photoEdits.single())
        assertTrue(client.photoReads.isEmpty())
        assertArrayEquals(original, model.loadEntryPhoto(existing.id, PHOTO.id))
        assertEquals(listOf(existing.id to PHOTO.id), client.photoReads)

        model.openEditor(existing.id)
        runCurrent()
        model.removeSavedPhoto(PHOTO.id)
        model.selectPhoto(replacement)
        runCurrent()
        model.saveEntry()
        runCurrent()
        assertEquals(emptyList<String>(), (client.photoEdits.last() as EntryPhotoEdit.Change).keepPhotoIds)
        assertArrayEquals(replacement, (client.photoEdits.last() as EntryPhotoEdit.Change).add.single())
        assertEquals(1, model.state.value.entries.single().photos.size)
        assertEquals(1, model.state.value.photoRevision)

        model.openEditor(existing.id)
        runCurrent()
        model.removeSavedPhoto(model.state.value.entries.single().photos.single().id)
        model.saveEntry()
        runCurrent()
        assertEquals(REMOVE_ALL_PHOTOS, client.photoEdits.last())
        assertFalse(model.state.value.entries.single().hasPhoto)
    }

    @Test
    fun restoredPhotoEditFallsBackToKeepOrRemoveRatherThanReplacingWithLostBytes() = runTest {
        for (remove in listOf(false, true)) {
            val existing = entry("existing").copy(photos = listOf(PHOTO))
            val client = FakeClient().apply { entries = listOf(existing) }
            val savedState = SavedStateHandle()
            val model = model(client, savedState = savedState)
            runCurrent()
            model.openEditor(existing.id)
            runCurrent()
            if (remove) model.removeSavedPhoto(PHOTO.id)
            model.selectPhoto(byteArrayOf(1))
            runCurrent()
            val restored = model(client, savedState = SavedStateHandle(savedState.snapshot()))
            runCurrent()
            assertTrue(restored.state.value.editor?.newPhotos.orEmpty().isEmpty())
            restored.changeTitle(existing.title)
            restored.saveEntry()
            runCurrent()
            assertEquals(if (remove) REMOVE_ALL_PHOTOS else EntryPhotoEdit.Keep, client.photoEdits.single())
        }
    }

    @Test
    fun editorMapsKeptRemovedAndAddedPhotosToTheEditInOrder() = runTest {
        val existing = entry("gallery").copy(photos = listOf(PHOTO, SECOND_PHOTO, THIRD_PHOTO))
        val client = FakeClient().apply { entries = listOf(existing) }
        val model = model(client)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        assertEquals(EntryPhotoEdit.Keep, model.state.value.editor?.photoEdit())

        model.removeSavedPhoto(SECOND_PHOTO.id)
        val first = byteArrayOf(1)
        val second = byteArrayOf(2)
        val editorId = checkNotNull(model.state.value.editor).id
        assertTrue(model.beginPhotoSelection(editorId))
        model.finishPhotoSelection(editorId, loads = listOf(suspend { first }, suspend { second }))
        runCurrent()
        val editor = checkNotNull(model.state.value.editor)
        assertEquals(listOf(PHOTO.id, THIRD_PHOTO.id), editor.keepPhotoIds)
        assertEquals(MAX_PHOTOS, editor.photoCount)
        // A full note refuses another pick or capture before any picker opens.
        assertFalse(model.beginPhotoSelection(editorId))
        // Restoring the removed photo would overflow the note while both new photos are attached.
        assertFalse(model.canRestoreSavedPhotos(editor))

        model.removeNewPhoto(0)
        val trimmed = checkNotNull(model.state.value.editor)
        assertEquals(listOf(second.toList()), trimmed.newPhotoJpegs.map(ByteArray::toList))
        assertTrue(model.canRestoreSavedPhotos(trimmed))
        model.restoreSavedPhotos()
        model.removeSavedPhoto(PHOTO.id)
        model.saveEntry()
        runCurrent()
        val edit = client.photoEdits.single() as EntryPhotoEdit.Change
        assertEquals(listOf(SECOND_PHOTO.id, THIRD_PHOTO.id), edit.keepPhotoIds)
        assertEquals(listOf(second.toList()), edit.add.map(ByteArray::toList))
        assertEquals(
            listOf(SECOND_PHOTO.id, THIRD_PHOTO.id),
            model.state.value.entries.single().photos.take(2).map { it.id },
        )
    }

    @Test
    fun picksBeyondTheLimitAreSkippedAndNewNotesSaveEveryPhoto() = runTest {
        val client = FakeClient()
        val model = model(client)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Five photos")
        val editorId = checkNotNull(model.state.value.editor).id
        assertTrue(model.beginPhotoSelection(editorId))
        val jpegs = (1..5).map { byteArrayOf(it.toByte()) }
        model.finishPhotoSelection(editorId, loads = jpegs.map { jpeg -> suspend { jpeg } })
        runCurrent()
        val editor = checkNotNull(model.state.value.editor)
        assertEquals(MAX_PHOTOS, editor.newPhotos.size)
        assertEquals(R.string.photo_limit_reached, editor.photoError)

        model.saveEntry()
        runCurrent()
        assertEquals(jpegs.take(MAX_PHOTOS).map { it.toList() }, client.savePhotos.single().map { it.toList() })
    }

    @Test
    fun aFailedPhotoKeepsTheOthersThatWerePrepared() = runTest {
        val model = model(FakeClient())
        runCurrent()
        model.openEditor()
        runCurrent()
        val editorId = checkNotNull(model.state.value.editor).id
        assertTrue(model.beginPhotoSelection(editorId))
        val kept = byteArrayOf(7)
        model.finishPhotoSelection(
            editorId,
            loads = listOf(suspend { error("unreadable image") }, suspend { kept }),
        )
        runCurrent()
        val editor = checkNotNull(model.state.value.editor)
        assertArrayEquals(kept, editor.newPhotoJpegs.single())
        assertEquals(R.string.photo_processing_failed, editor.photoError)
        assertEquals(PhotoAcquisition.Idle, editor.photoAcquisition)
    }

    @Test
    fun pickerLimitFollowsTheOpenPhotoSlots() {
        val editor = EditorUiState(
            id = "editor",
            wantsLocation = false,
            entryId = "gallery",
            originalEntry = entry("gallery").copy(photos = listOf(PHOTO, SECOND_PHOTO)),
        )
        assertEquals(2, openPhotoSlots(editor, MAX_PHOTOS))
        assertEquals(PhotoPickerMode.Multiple(2), photoPickerMode(openPhotoSlots(editor, MAX_PHOTOS)))
        val oneLeft = editor.copy(newPhotos = listOf(JpegBytes(byteArrayOf(1))))
        assertEquals(PhotoPickerMode.Single, photoPickerMode(openPhotoSlots(oneLeft, MAX_PHOTOS)))
        val full = oneLeft.copy(newPhotos = oneLeft.newPhotos + JpegBytes(byteArrayOf(2)))
        assertEquals(0, openPhotoSlots(full, MAX_PHOTOS))
        assertNull(photoPickerMode(openPhotoSlots(full, MAX_PHOTOS)))
        val emptied = editor.copy(keepPhotoIds = emptyList())
        assertEquals(PhotoPickerMode.Multiple(MAX_PHOTOS), photoPickerMode(openPhotoSlots(emptied, MAX_PHOTOS)))
        assertEquals(0, openPhotoSlots(full, maxPhotos = 3))
    }

    @Test
    fun keptPhotoIdsSurviveDraftsAndProcessRestarts() = runTest {
        val existing = entry("gallery").copy(photos = listOf(PHOTO, SECOND_PHOTO, THIRD_PHOTO))
        val store = FakeOfflineStore().apply { cacheEntries(listOf(existing)) }
        val offline = offlineClient()
        val model = model(offline, store = store)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.removeSavedPhoto(SECOND_PHOTO.id)
        runCurrent()
        assertEquals(listOf(PHOTO.id, THIRD_PHOTO.id), store.draft(existing.id)?.keepPhotoIds)
        model.dismissEditor()
        runCurrent()

        val relaunched = model(offlineClient(), store = store)
        runCurrent()
        relaunched.openEditor(existing.id)
        runCurrent()
        val restored = checkNotNull(relaunched.state.value.editor)
        assertEquals(listOf(PHOTO.id, THIRD_PHOTO.id), restored.keepPhotoIds)
        assertEquals(EntryPhotoEdit.Change(listOf(PHOTO.id, THIRD_PHOTO.id), emptyList()), restored.photoEdit())
        relaunched.restoreSavedPhotos()
        runCurrent()
        assertNull(store.draft(existing.id)?.keepPhotoIds)

        val client = FakeClient().apply { entries = listOf(existing) }
        val savedState = SavedStateHandle()
        val online = model(client, savedState = savedState)
        runCurrent()
        online.openEditor(existing.id)
        runCurrent()
        online.removeSavedPhoto(PHOTO.id)
        val snapshot = savedState.snapshot()
        assertTrue(snapshot.values.all { it == null || it is String || it is Boolean })
        val afterDeath = model(client, savedState = SavedStateHandle(snapshot))
        runCurrent()
        assertEquals(listOf(SECOND_PHOTO.id, THIRD_PHOTO.id), afterDeath.state.value.editor?.keepPhotoIds)
    }

    @Test
    fun aRecordingIsCheckedAndUploadedWithANewNote() = runTest {
        val client = FakeClient()
        val model = model(client)
        runCurrent()
        model.openEditor()
        model.changeTitle("Birdsong")
        val editorId = checkNotNull(model.state.value.editor).id
        assertTrue(model.requestRecordingPermission(editorId))
        assertEquals(AudioRecording.RequestingPermission, model.state.value.editor?.recording)
        assertFalse(model.state.value.editor!!.canSave)
        assertTrue(model.finishRecordingPermission(editorId, granted = true))
        assertTrue(model.beginRecording(editorId, startedAtMillis = 10))
        assertEquals(AudioRecording.Recording(10), model.state.value.editor?.recording)
        assertFalse(model.beginRecording(editorId, startedAtMillis = 20))
        model.saveEntry()
        runCurrent()
        assertTrue(client.saves.isEmpty())

        model.finishRecording(editorId, byteArrayOf(1, 2, 3))
        val editor = checkNotNull(model.state.value.editor)
        assertEquals(AudioRecording.Idle, editor.recording)
        assertEquals(RecordedAudio(byteArrayOf(1, 2, 3), 3000u), editor.newAudio)
        assertReplaces(byteArrayOf(1, 2, 3), editor.audioEdit())
        model.saveEntry()
        runCurrent()
        assertArrayEquals(byteArrayOf(1, 2, 3), client.saveAudio.single())
        assertEquals(3000u, model.state.value.entries.single().audio?.durationMs)
    }

    @Test
    fun deniedPermissionAndRejectedRecordingsKeepNoClip() = runTest {
        val model = model(FakeClient())
        runCurrent()
        model.openEditor()
        val editorId = checkNotNull(model.state.value.editor).id
        assertTrue(model.requestRecordingPermission(editorId))
        assertFalse(model.finishRecordingPermission(editorId, granted = false))
        assertEquals(R.string.audio_permission_denied, model.state.value.editor?.audioError)
        // A permission result that arrives for an editor that never asked does not start recording.
        assertFalse(model.finishRecordingPermission(editorId, granted = true))

        for ((clip, error) in listOf(
            ByteArray(MAX_AUDIO_BYTES + 1) to R.string.audio_too_large,
            ByteArray(0) to R.string.audio_invalid,
            null to R.string.audio_record_failed,
        )) {
            assertTrue(model.beginRecording(editorId, startedAtMillis = 0))
            model.finishRecording(editorId, clip)
            val editor = checkNotNull(model.state.value.editor)
            assertEquals(error, editor.audioError)
            assertNull(editor.newAudio)
            assertEquals(AudioRecording.Idle, editor.recording)
        }

        assertTrue(model.beginRecording(editorId, startedAtMillis = 0))
        model.cancelRecording()
        model.finishRecording(editorId, byteArrayOf(1))
        assertNull(model.state.value.editor?.newAudio)
        assertEquals(EntryAudioEdit.Keep, model.state.value.editor?.audioEdit())
    }

    @Test
    fun editKeepsRemovesRestoresAndReplacesTheSavedClip() = runTest {
        val existing = entry("recorded").copy(audio = AUDIO)
        val client = FakeClient().apply {
            entries = listOf(existing)
            readAudio = { byteArrayOf(9) }
        }
        val model = model(client)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        assertEquals(AUDIO, model.state.value.editor?.keptSavedAudio)
        model.changeNote("Same clip")
        model.saveEntry()
        runCurrent()
        assertEquals(EntryAudioEdit.Keep, client.audioEdits.single())
        assertTrue(client.audioReads.isEmpty())
        assertArrayEquals(byteArrayOf(9), model.loadEntryAudio(existing.id, AUDIO.id))
        assertArrayEquals(byteArrayOf(9), model.loadEntryAudio(existing.id, AUDIO.id))
        assertEquals(listOf(existing.id to AUDIO.id), client.audioReads)

        model.openEditor(existing.id)
        runCurrent()
        model.removeAudio()
        assertEquals(EntryAudioEdit.Remove, model.state.value.editor?.audioEdit())
        assertNull(model.state.value.editor?.keptSavedAudio)
        model.restoreSavedAudio()
        assertEquals(EntryAudioEdit.Keep, model.state.value.editor?.audioEdit())
        val editorId = checkNotNull(model.state.value.editor).id
        model.beginRecording(editorId, startedAtMillis = 0)
        model.finishRecording(editorId, byteArrayOf(5, 6))
        assertReplaces(byteArrayOf(5, 6), model.state.value.editor?.audioEdit())
        model.saveEntry()
        runCurrent()
        assertReplaces(byteArrayOf(5, 6), client.audioEdits.last())
        val replaced = checkNotNull(model.state.value.entries.single().audio)
        assertEquals(2000u, replaced.durationMs)

        model.openEditor(existing.id)
        runCurrent()
        model.removeAudio()
        model.saveEntry()
        runCurrent()
        assertEquals(EntryAudioEdit.Remove, client.audioEdits.last())
        assertNull(model.state.value.entries.single().audio)
    }

    @Test
    fun clipRemovalsSurviveDraftsAndARecordingIsReportedLostAfterProcessDeath() = runTest {
        val existing = entry("recorded").copy(audio = AUDIO)
        val store = FakeOfflineStore().apply { cacheEntries(listOf(existing)) }
        val model = model(offlineClient(), store = store)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.removeAudio()
        runCurrent()
        assertEquals(true, store.draft(existing.id)?.removeAudio)
        model.saveEntry()
        runCurrent()
        assertEquals(EntryAudioEdit.Remove, store.pendingSaves().single().audio)

        val client = FakeClient().apply { entries = listOf(existing) }
        val savedState = SavedStateHandle()
        val online = model(client, savedState = savedState)
        runCurrent()
        online.openEditor(existing.id)
        runCurrent()
        val editorId = checkNotNull(online.state.value.editor).id
        online.beginRecording(editorId, startedAtMillis = 0)
        online.finishRecording(editorId, byteArrayOf(1))
        val snapshot = savedState.snapshot()
        assertTrue(snapshot.values.all { it == null || it is String || it is Boolean || it is Long })
        val afterDeath = model(client, savedState = SavedStateHandle(snapshot))
        runCurrent()
        val restored = checkNotNull(afterDeath.state.value.editor)
        assertNull(restored.newAudio)
        assertEquals(R.string.audio_not_restored, restored.audioError)
        assertEquals(EntryAudioEdit.Keep, restored.audioEdit())
    }

    @Test
    fun photoLoadsAskForAndCacheEachPhotoById() = runTest {
        val client = FakeClient().apply { readPhoto = { photoId -> photoId.toByteArray() } }
        val model = model(client)
        runCurrent()
        assertArrayEquals(PHOTO.id.toByteArray(), model.loadEntryPhoto("entry-1", PHOTO.id))
        assertArrayEquals(SECOND_PHOTO.id.toByteArray(), model.loadEntryPhoto("entry-1", SECOND_PHOTO.id))
        assertArrayEquals(PHOTO.id.toByteArray(), model.loadEntryPhoto("entry-1", PHOTO.id))
        assertEquals(listOf("entry-1" to PHOTO.id, "entry-1" to SECOND_PHOTO.id), client.photoReads)
    }

    @Test
    fun deniedAndTimedOutLocationDoNotBlockSavingWithoutIt() = runTest {
        val client = FakeClient()
        val prefs = FakePreferences()
        var locationCalls = 0
        var cancellations = 0
        val model = model(
            client,
            prefs,
            provider = CurrentLocationProvider {
                locationCalls++
                try {
                    awaitCancellation()
                } finally {
                    cancellations++
                }
            },
        )
        assertFalse(prefs.attachLocationByDefault)
        assertEquals(R.string.auth_busy, model.saveSettings("", true))
        runCurrent()
        assertNull(model.saveSettings("", true))
        assertTrue(prefs.attachLocationByDefault)
        model.openEditor()
        runCurrent()
        model.changeTitle("Optional location")
        runCurrent()
        val editor = checkNotNull(model.state.value.editor)
        assertTrue(editor.wantsLocation)
        assertEquals(0, locationCalls)

        assertTrue(model.requestLocation(editor.id, hasPermission = false))
        model.finishLocationPermission(editor.id, granted = false, isForeground = true)
        assertEquals(EditorLocation.Denied, model.state.value.editor?.location)
        assertEquals(0, locationCalls)

        model.requestLocation(editor.id, hasPermission = true)
        advanceTimeBy(10_001)
        assertEquals(EditorLocation.TimedOut, model.state.value.editor?.location)
        assertEquals(1, cancellations)

        model.requestLocation(editor.id, hasPermission = true)
        runCurrent()
        model.saveEntry()
        runCurrent()
        assertEquals(2, cancellations)
        assertNull(client.saves.single().first.location)
        assertNull(model.state.value.editor)
    }

    @Test
    fun dismissedCaptureIsCancelledAndCoordinatesAreNotRestored() = runTest {
        val prefs = FakePreferences(attachLocationByDefault = true)
        val client = FakeClient()
        val savedState = SavedStateHandle()
        val fix = EntryLocation(60.17, 24.94)
        var firstCapture = true
        var cancelled = false
        val model = model(
            client,
            prefs,
            savedState,
            CurrentLocationProvider {
                if (firstCapture) {
                    firstCapture = false
                    try {
                        awaitCancellation()
                    } finally {
                        cancelled = true
                    }
                } else {
                    EditorLocation.Attached(fix)
                }
            },
        )
        runCurrent()
        model.openEditor()
        runCurrent()
        val dismissedId = checkNotNull(model.state.value.editor).id
        model.requestLocation(dismissedId, hasPermission = true)
        runCurrent()
        model.dismissEditor()
        runCurrent()
        assertTrue(cancelled)

        model.openEditor()
        runCurrent()
        model.changeTitle("Saved text")
        val currentId = checkNotNull(model.state.value.editor).id
        model.requestLocation(currentId, hasPermission = true)
        runCurrent()
        assertEquals(EditorLocation.Attached(fix), model.state.value.editor?.location)

        val restored =
            model(client, prefs, SavedStateHandle(savedState.keys().associateWith { savedState.get<Any?>(it) }))
        val editor = checkNotNull(restored.state.value.editor)
        assertEquals("", editor.title)
        assertTrue(editor.wantsLocation)
        assertEquals(EditorLocation.Idle, editor.location)
        assertNull(editor.draft().location)
        model.saveEntry()
        runCurrent()
        assertEquals(fix, client.saves.single().first.location)
        assertEquals(fix, model.state.value.entries.single().location)
    }

    @Test
    fun editKeepsSavedLocationWhenCaptureIsDeniedOrInterrupted() = runTest {
        val existing = entry("existing").copy(note = "Original note", location = EntryLocation(60.17, 24.94))
        val client = FakeClient().apply { entries = listOf(existing) }
        var locationCalls = 0
        var cancelled = false
        val model = model(
            client,
            FakePreferences(attachLocationByDefault = true),
            provider = CurrentLocationProvider {
                locationCalls++
                try {
                    awaitCancellation()
                } finally {
                    cancelled = true
                }
            },
        )
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        val editor = checkNotNull(model.state.value.editor)
        assertEquals(EntryDraft(existing.title, existing.note, existing.location), editor.draft())
        assertFalse(editor.wantsLocation)
        assertEquals(0, locationCalls)

        assertTrue(model.requestLocation(editor.id, hasPermission = false))
        model.finishLocationPermission(editor.id, granted = true, isForeground = false)
        runCurrent()
        assertEquals(0, locationCalls)
        model.requestLocation(editor.id, hasPermission = true)
        runCurrent()
        model.stopLocationCapture()
        runCurrent()
        assertEquals(1, locationCalls)
        assertTrue(cancelled)
        assertEquals(existing.location, model.state.value.editor?.draft()?.location)

        assertTrue(model.requestLocation(editor.id, hasPermission = false))
        model.finishLocationPermission(editor.id, granted = false, isForeground = true)
        assertEquals(EditorLocation.Denied, model.state.value.editor?.location)
        model.changeNote("Edited note")
        model.saveEntry()
        runCurrent()

        assertEquals(
            existing.id to EntryDraft(existing.title, "Edited note", existing.location),
            client.updates.single(),
        )
        assertTrue(client.saves.isEmpty())
        assertEquals(listOf(existing.copy(note = "Edited note")), model.state.value.entries)
        assertNull(model.state.value.editor)
    }

    @Test
    fun mapNotesKeepOverlappingEntriesDistinctAndTrackConfirmedCreatesAndDeletes() = runTest {
        val point = EntryLocation(60.17, 24.94)
        val located = entry("located").copy(title = "Same title", location = point)
        val unlocated = entry("unlocated")
        val client = FakeClient().apply { entries = listOf(located, unlocated) }
        val model = model(client, provider = CurrentLocationProvider { EditorLocation.Attached(point) })
        fun mapNotes() = locatedNotes(model.state.value.entries)

        runCurrent()
        assertEquals(listOf(LocatedNote(located, point)), mapNotes())

        val confirmation = CompletableDeferred<Unit>()
        client.beforeSave = { confirmation.await() }
        model.openEditor()
        runCurrent()
        model.changeTitle(located.title)
        model.changeLocationIntent(true)
        model.requestLocation(checkNotNull(model.state.value.editor).id, hasPermission = true)
        runCurrent()
        model.saveEntry()
        runCurrent()
        assertEquals(listOf(located.id), mapNotes().map { it.entry.id })

        confirmation.complete(Unit)
        runCurrent()
        val created = mapNotes().single { it.entry.id != located.id }
        assertEquals(setOf(located.id, created.entry.id), mapNotes().map { it.entry.id }.toSet())
        assertEquals(listOf(point, point), mapNotes().map { it.location })

        model.deleteEntry(located.id)
        runCurrent()
        assertEquals(listOf(created), mapNotes())
        model.deleteEntry(created.entry.id)
        runCurrent()
        assertTrue(mapNotes().isEmpty())
        assertEquals(listOf(unlocated), model.state.value.entries)
    }

    @Test
    fun editCanReplaceOrExplicitlyRemoveLocation() = runTest {
        val existing = entry("existing").copy(location = EntryLocation(60.17, 24.94))
        val replacement = EntryLocation(61.50, 23.76)
        val client = FakeClient().apply { entries = listOf(existing) }
        val model = model(client, provider = CurrentLocationProvider { EditorLocation.Attached(replacement) })
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        val editorId = checkNotNull(model.state.value.editor).id
        model.requestLocation(editorId, hasPermission = true)
        runCurrent()
        assertEquals(replacement, model.state.value.editor?.draft()?.location)
        model.changeSavedLocationIntent(remove = false)
        assertEquals(existing.location, model.state.value.editor?.draft()?.location)
        model.requestLocation(editorId, hasPermission = true)
        runCurrent()
        model.saveEntry()
        runCurrent()
        assertEquals(existing.id to EntryDraft(existing.title, null, replacement), client.updates.single())
        assertEquals(replacement, model.state.value.entries.single().location)
        assertEquals(
            existing.id to replacement,
            locatedNotes(model.state.value.entries).single().let {
                it.entry.id to
                    it.location
            },
        )

        model.openEditor(existing.id)
        runCurrent()
        model.changeSavedLocationIntent(remove = true)
        model.saveEntry()
        runCurrent()
        assertEquals(existing.id to EntryDraft(existing.title, null, null), client.updates.last())
        assertEquals(listOf(existing.copy(location = null)), model.state.value.entries)
        assertTrue(locatedNotes(model.state.value.entries).isEmpty())
    }

    @Test
    fun restoredEditWaitsForRefreshAndRestoresKeepOrRemoveIntentRatherThanCoordinates() = runTest {
        for (remove in listOf(false, true)) {
            val existing = entry("existing").copy(location = EntryLocation(60.17, 24.94))
            val client = FakeClient().apply { entries = listOf(existing) }
            val savedState = SavedStateHandle()
            val replacement = EntryLocation(61.50, 23.76)
            val model =
                model(
                    client,
                    savedState = savedState,
                    provider = CurrentLocationProvider {
                        EditorLocation.Attached(replacement)
                    },
                )
            runCurrent()
            model.openEditor(existing.id)
            runCurrent()
            model.changeTitle("Restored title")
            model.changeNote("Restored note")
            if (remove) model.changeSavedLocationIntent(remove = true)
            model.requestLocation(checkNotNull(model.state.value.editor).id, hasPermission = true)
            runCurrent()
            assertEquals(replacement, model.state.value.editor?.draft()?.location)

            val snapshot = savedState.snapshot()
            assertTrue(snapshot.values.all { it == null || it is String || it is Boolean })
            val initialRead = CompletableDeferred<List<LogEntry>>()
            client.oldRead = initialRead
            val restored = model(client, savedState = SavedStateHandle(snapshot))
            runCurrent()
            val editor = checkNotNull(restored.state.value.editor)
            assertEquals(existing.id, editor.entryId)
            assertEquals("", editor.title)
            assertEquals("", editor.note)
            restored.changeTitle("Restored title")
            restored.changeNote("Restored note")
            assertEquals(EditorLocation.Idle, editor.location)
            assertEquals(remove, editor.removeSavedLocation)
            assertNull(editor.originalEntry)
            assertFalse(editor.canSave)
            restored.saveEntry()
            runCurrent()
            assertTrue(client.updates.isEmpty())

            val reloaded = existing.copy(location = EntryLocation(60.45, 22.27))
            client.entries = listOf(reloaded)
            initialRead.complete(client.entries)
            runCurrent()
            assertTrue(restored.state.value.editor?.canSave == true)
            restored.saveEntry()
            runCurrent()
            val expected = EntryDraft("Restored title", "Restored note", reloaded.location.takeUnless { remove })
            assertEquals(existing.id to expected, client.updates.single())
        }
    }

    @Test
    fun restoredEditCannotSaveIfRefreshFailsOrTheEntryIsMissing() = runTest {
        val existing = entry("existing").copy(location = EntryLocation(60.17, 24.94))
        val client = FakeClient().apply { entries = listOf(existing) }
        val savedState = SavedStateHandle()
        val model = model(client, savedState = savedState)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.changeNote("Keep my draft")

        val initialRead = CompletableDeferred<List<LogEntry>>()
        client.oldRead = initialRead
        val restored = model(client, savedState = SavedStateHandle(savedState.snapshot()))
        runCurrent()
        initialRead.completeExceptionally(FieldlogException.Network("offline"))
        runCurrent()
        assertEquals(R.string.network_error, restored.state.value.refreshError)
        assertFalse(checkNotNull(restored.state.value.editor).canSave)
        restored.saveEntry()
        runCurrent()
        assertTrue(client.updates.isEmpty())

        client.oldRead = null
        client.entries = emptyList()
        restored.refresh()
        runCurrent()
        assertNull(restored.state.value.refreshError)
        assertEquals("", restored.state.value.editor?.note)
        assertFalse(checkNotNull(restored.state.value.editor).canSave)
        restored.saveEntry()
        runCurrent()
        assertTrue(client.updates.isEmpty())
    }

    @Test
    fun failedEditRetainsDraftAndRetryCannotBeOverwrittenByAnOldRefresh() = runTest {
        val existing = entry("existing").copy(location = EntryLocation(60.17, 24.94))
        val client = FakeClient().apply { entries = listOf(existing, entry("other")) }
        val model = model(client)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.changeTitle("")
        model.saveEntry()
        assertEquals(listOf(DraftIssue.EMPTY_TITLE), model.state.value.editor?.issues)
        runCurrent()
        assertTrue(client.updates.isEmpty())

        model.changeTitle("Updated title")
        val response = CompletableDeferred<Unit>()
        client.beforeSave = { response.await() }
        model.saveEntry()
        model.saveEntry()
        model.dismissEditor()
        runCurrent()
        assertEquals(1, client.updates.size)
        assertTrue(model.state.value.editor?.isSaving == true)
        response.completeExceptionally(FieldlogException.Network("response lost"))
        runCurrent()
        assertEquals(R.string.edit_unconfirmed, model.state.value.editor?.saveError)
        assertEquals(client.updates.single().second, model.state.value.editor?.draft())
        assertEquals(existing, model.state.value.entries.first { it.id == existing.id })

        val beforeUpdate = CompletableDeferred<List<LogEntry>>()
        client.oldRead = beforeUpdate
        model.refresh()
        runCurrent()
        client.oldRead = null
        client.beforeSave = {}
        model.saveEntry()
        runCurrent()
        assertEquals(client.updates[0], client.updates[1])
        assertNull(model.state.value.editor)
        beforeUpdate.complete(listOf(existing, entry("other")))
        runCurrent()
        assertEquals(setOf(existing.copy(title = "Updated title"), entry("other")), model.state.value.entries.toSet())
        assertNull(model.state.value.refreshError)
    }

    @Test
    fun editsSendTheirBaseRevisionAndStaleEditsKeepTheDraft() = runTest {
        val existing = entry("existing").copy(revision = 4uL)
        val client = FakeClient().apply { entries = listOf(existing) }
        val model = model(client)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.changeTitle("Edited elsewhere first")
        client.entries = listOf(existing.copy(title = "Changed elsewhere", revision = 5uL))
        model.saveEntry()
        runCurrent()
        assertEquals(listOf<ULong?>(4uL), client.baseRevisions)
        assertEquals(R.string.edit_conflict, model.state.value.editor?.saveError)
        assertEquals("Edited elsewhere first", model.state.value.editor?.title)

        val queued =
            PendingSave(
                "edit",
                existing.id,
                EntryDraft("Queued", null, null),
                EntryPhotoEdit.Keep,
                EntryAudioEdit.Keep,
                4uL,
            )
        val store = FakeOfflineStore().apply {
            cacheEntries(listOf(existing))
            enqueue(queued)
        }
        val offlineClient = FakeClient().apply { entries = listOf(existing.copy(revision = 5uL)) }
        val offline = model(offlineClient, store = store)
        runCurrent()
        assertEquals(listOf<ULong?>(4uL), offlineClient.baseRevisions)
        assertEquals(queued.requestId, offline.state.value.conflicts[queued.requestId]?.requestId)
        assertEquals(offlineClient.entries.single(), offline.state.value.conflictServerEntries[queued.requestId])
        assertEquals(listOf(queued.requestId), offlineClient.updateRequests)
        assertEquals(listOf(queued), store.pendingSaves())
    }

    @Test
    fun restoredDraftUsesItsOriginalRevisionAndDoesNotBlockIndependentSaves() = runTest {
        val existing = entry("shared").copy(revision = 3uL)
        val current = existing.copy(title = "New server text", revision = 4uL, photos = listOf(PHOTO))
        val client = FakeClient().apply { entries = listOf(existing) }
        val store = FakeOfflineStore()
        val first = model(client, store = store)
        runCurrent()
        first.openEditor(existing.id)
        runCurrent()
        first.changeTitle("My draft")
        runCurrent()
        first.dismissEditor()
        client.entries = listOf(current)
        val reopened = model(client, store = store)
        runCurrent()
        reopened.openEditor(existing.id)
        runCurrent()
        reopened.saveEntry()
        runCurrent()
        val queued = store.pendingSaves().single()
        assertEquals(3uL, queued.baseRevision)
        assertEquals(current, reopened.state.value.conflictServerEntries[queued.requestId])
        reopened.openEditor()
        runCurrent()
        reopened.changeTitle("Independent")
        reopened.saveEntry()
        runCurrent()
        assertEquals("Independent", client.saves.single().first.title)
        assertEquals(listOf(queued), store.pendingSaves())
        val restarted = model(client, store = store)
        runCurrent()
        assertEquals(listOf(queued.requestId, queued.requestId), client.updateRequests)
        restarted.resolveConflict(queued.requestId, ConflictDecision.KeepServer, current.revision, "", "")
        runCurrent()
        assertTrue(store.pendingSaves().isEmpty())
        assertTrue(current in client.entries)
    }

    @Test
    fun offlineRestartCanInspectEverySubmissionWithoutAuthorizingARebase() = runTest {
        val server = entry("edited").copy(revision = 9uL)
        val jpeg = byteArrayOf(9, 2, 5)
        val edit =
            PendingSave(
                "stale",
                server.id,
                EntryDraft("Mine", "Body", EntryLocation(2.0, 1.0)),
                EntryPhotoEdit.Change(emptyList(), listOf(jpeg)),
                EntryAudioEdit.Keep,
                4uL,
            )
        val other = pending("independent")
        val store = FakeOfflineStore().apply {
            cacheEntries(listOf(server))
            enqueue(edit)
            enqueue(other)
        }
        val offline = model(offlineClient(), store = store)
        runCurrent()
        val inspected = checkNotNull(offline.queuedSubmission(edit.requestId))
        assertEquals(edit.draft, inspected.draft)
        assertArrayEquals(jpeg, (inspected.photo as EntryPhotoEdit.Change).add.single())
        assertEquals(other, offline.queuedSubmission(other.requestId))
        assertFalse(edit.requestId in offline.state.value.conflictServerEntries)
        offline.resolveConflict(edit.requestId, ConflictDecision.Revise, server.revision, "Not reviewed", "")
        runCurrent()
        assertEquals(listOf(edit, other), store.pendingSaves())
    }

    @Test
    fun staleReviewCannotRebaseAndExplicitPhotoChoiceSurvivesRestart() = runTest {
        val current = entry("shared").copy(revision = 7uL, photos = listOf(PHOTO))
        val queued =
            PendingSave(
                "old",
                current.id,
                EntryDraft("Mine", null, null),
                EntryPhotoEdit.Change(emptyList(), listOf(byteArrayOf(9))),
                EntryAudioEdit.Keep,
                4uL,
            )
        val store = FakeOfflineStore().apply { enqueue(queued) }
        val client = FakeClient().apply { entries = listOf(current) }
        val model = model(client, store = store)
        runCurrent()
        val newer = current.copy(revision = 8uL)
        client.entries = listOf(newer)
        model.refresh()
        runCurrent()
        model.resolveConflict(queued.requestId, ConflictDecision.Revise, current.revision, "Wrong base", "")
        runCurrent()
        assertEquals(listOf(queued), store.pendingSaves())
        client.beforeSave = { throw FieldlogException.Network("offline") }
        model.resolveConflict(
            queued.requestId,
            ConflictDecision.Revise,
            newer.revision,
            "Reviewed",
            "",
            keepServerPhoto = true,
        )
        runCurrent()
        val replacement = store.pendingSaves().single()
        assertEquals(newer.revision, replacement.baseRevision)
        assertEquals(EntryPhotoEdit.Keep, replacement.photo)
        val restarted = model(offlineClient(), store = store)
        runCurrent()
        assertEquals(replacement, restarted.queuedSubmission(replacement.requestId))
        assertNull(restarted.queuedSubmission(queued.requestId))
    }

    @Test
    fun expiredCreateCannotBlockIndependentReplayOrBeRekeyedWithoutConsent() = runTest {
        val first = pending("expired")
        val independent = pending("independent")
        val store = FakeOfflineStore().apply {
            enqueue(first)
            enqueue(independent)
        }
        val client = FakeClient()
        client.beforeSave = {
            if (client.saves.last().second == first.requestId) throw FieldlogException.Server(410u, "expired", null)
        }
        val model = model(client, store = store)
        model.setForeground(true)
        runCurrent()
        assertEquals(listOf(first.requestId, independent.requestId), client.saves.map { it.second })
        assertEquals(listOf(first), store.pendingSaves())
        model.retryPending()
        advanceTimeBy(150_000)
        runCurrent()
        assertEquals(2, client.saves.size)
        assertTrue(first.requestId in model.state.value.conflictServerEntries)
        model.resolveConflict(first.requestId, ConflictDecision.Copy, null, "", "")
        runCurrent()
        assertEquals(first.draft, client.saves.last().first)
        assertFalse(first.requestId == client.saves.last().second)
        assertTrue(store.pendingSaves().isEmpty())
    }

    @Test
    fun revisedAndCopiedDecisionsReplaceOnlyTheReviewedSubmissionDurably() = runTest {
        val current = entry("shared").copy(revision = 7uL, photos = listOf(PHOTO))
        val jpeg = byteArrayOf(4, 1, 2)
        val draft = EntryDraft("My draft", "Local body", EntryLocation(12.0, 13.0))
        for (decision in listOf(ConflictDecision.Copy, ConflictDecision.Revise)) {
            val queued =
                PendingSave(
                    "stale-edit",
                    current.id,
                    draft,
                    EntryPhotoEdit.Change(emptyList(), listOf(jpeg)),
                    EntryAudioEdit.Keep,
                    4uL,
                )
            val store = FakeOfflineStore().apply { enqueue(queued) }
            val client = FakeClient().apply { entries = listOf(current) }
            val model = model(client, store = store)
            runCurrent()
            store.failEnqueue = true
            model.resolveConflict(queued.requestId, decision, current.revision, "Merged title", "Merged body")
            runCurrent()
            assertEquals(listOf(queued), store.pendingSaves())
            store.failEnqueue = false
            client.beforeSave = { throw FieldlogException.Network("offline") }
            model.resolveConflict(queued.requestId, decision, current.revision, "Merged title", "Merged body")
            runCurrent()
            val replacement = store.pendingSaves().single()
            assertFalse(replacement.requestId == queued.requestId)
            assertArrayEquals(jpeg, (replacement.photo as EntryPhotoEdit.Change).add.single())
            assertEquals(draft.location, replacement.draft.location)
            val nextClient = FakeClient().apply { entries = listOf(current) }
            model(nextClient, store = store)
            runCurrent()
            if (decision == ConflictDecision.Copy) {
                assertNull(replacement.entryId)
                assertNull(replacement.baseRevision)
                assertEquals(listOf(draft to replacement.requestId), nextClient.saves)
                assertTrue(current in nextClient.entries)
            } else {
                assertEquals(listOf(replacement.requestId), nextClient.updateRequests)
                assertEquals(listOf<ULong?>(7uL), nextClient.baseRevisions)
                assertEquals("Merged title", nextClient.entries.single().title)
            }
            assertTrue(store.pendingSaves().isEmpty())
        }
    }

    @Test
    fun invalidBackendDoesNotReplaceClientOrChangePreferences() = runTest {
        val client = FakeClient().apply { entries = listOf(entry("current entry")) }
        val prefs = FakePreferences()
        val model = model(client, prefs)
        runCurrent()
        assertEquals(R.string.backend_url_invalid, model.saveSettings("https://", true))
        assertEquals("", prefs.backendOverride)
        assertFalse(prefs.attachLocationByDefault)
        assertFalse(client.closed)
        assertNotNull(model.state.value.entries.singleOrNull())
    }

    @Test
    fun cachedEntryAndDraftIntentsSurviveFreshLaunchAndCanBeDiscarded() = runTest {
        val existing = entry("cached").copy(location = EntryLocation(60.17, 24.94), photos = listOf(PHOTO))
        val store = FakeOfflineStore().apply { cacheEntries(listOf(existing)) }
        val offline = FakeClient().apply { beforeList = { throw FieldlogException.Network("offline") } }
        val model =
            model(
                offline,
                provider = CurrentLocationProvider {
                    EditorLocation.Attached(EntryLocation(61.5, 23.7))
                },
                store = store,
            )
        runCurrent()
        assertEquals(listOf(existing), model.state.value.entries)
        assertEquals(R.string.network_error, model.state.value.refreshError)
        model.openEditor(existing.id)
        runCurrent()
        model.changeNote("Saved locally")
        model.removeSavedPhoto(PHOTO.id)
        model.changeSavedLocationIntent(remove = true)
        model.requestLocation(checkNotNull(model.state.value.editor).id, hasPermission = true)
        model.selectPhoto(byteArrayOf(1, 2))
        runCurrent()
        assertEquals(
            LocalDraft(
                existing.id,
                existing.title,
                "Saved locally",
                true,
                keepPhotoIds = emptyList(),
                baseRevision = existing.revision,
            ),
            store.draft(existing.id),
        )
        assertNotNull(model.state.value.editor?.draft()?.location)
        model.dismissEditor()

        val relaunched = model(FakeClient().apply { beforeList = offline.beforeList }, store = store)
        runCurrent()
        relaunched.openEditor(existing.id)
        runCurrent()
        val restored = checkNotNull(relaunched.state.value.editor)
        assertEquals("Saved locally", restored.note)
        assertNull(restored.draft().location)
        assertTrue(restored.newPhotos.isEmpty())
        assertEquals(REMOVE_ALL_PHOTOS, restored.photoEdit())
        relaunched.discardDraft()
        runCurrent()
        assertNull(store.draft(existing.id))
        relaunched.openEditor(existing.id)
        runCurrent()
        assertEquals(existing.location, relaunched.state.value.editor?.draft()?.location)
        assertEquals(EntryPhotoEdit.Keep, relaunched.state.value.editor?.photoEdit())
    }

    @Test
    fun saveIsDurableBeforeNetworkAndRelaunchReusesTheEntireQueuedCreate() = runTest {
        val store = FakeOfflineStore()
        val offline = FakeClient().apply { beforeSave = { throw FieldlogException.Network("response lost") } }
        val model = model(offline, store = store)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Queued photo")
        val jpeg = byteArrayOf(1, 2, 3)
        model.selectPhoto(jpeg)
        runCurrent()
        store.failEnqueue = true
        model.saveEntry()
        runCurrent()
        assertTrue(offline.saves.isEmpty())
        assertEquals(R.string.offline_enqueue_failed, model.state.value.editor?.saveError)
        assertEquals("Queued photo", store.draft(null)?.title)

        store.failEnqueue = false
        val response = CompletableDeferred<Unit>()
        offline.beforeSave = {
            assertEquals(offline.saves.single().second, store.pendingSaves().single().requestId)
            assertNull(store.draft(null))
            response.await()
        }
        model.saveEntry()
        runCurrent()
        val pending = store.pendingSaves().single()
        assertNull(model.state.value.editor)
        assertEquals(1, model.state.value.pending.size)
        model.discardPending(pending.requestId)
        assertEquals(R.string.backend_busy, model.saveSettings("https://other.example", false))
        assertEquals(listOf(pending), store.pendingSaves())
        response.completeExceptionally(FieldlogException.Network("response lost"))
        runCurrent()
        assertEquals(R.string.offline_sync_network, model.state.value.syncError)

        val online = FakeClient()
        val relaunched = model(online, store = store)
        runCurrent()
        assertEquals(offline.saves, online.saves)
        assertArrayEquals(jpeg, online.savePhotos.single().single())
        assertTrue(store.pendingSaves().isEmpty())
        assertTrue(relaunched.state.value.pending.isEmpty())
        assertEquals(online.entries, store.cachedEntries())
    }

    @Test
    fun permanentFailureStopsFifoUntilManualRetryOrDiscardAndProtectsPendingEdit() = runTest {
        val existing = entry("cached")
        val edit =
            PendingSave("edit", existing.id, EntryDraft("Edited", null, null), EntryPhotoEdit.Keep, EntryAudioEdit.Keep)
        val create =
            PendingSave("create", null, EntryDraft("Second", null, null), EntryPhotoEdit.Keep, EntryAudioEdit.Keep)
        val store = FakeOfflineStore().apply {
            cacheEntries(listOf(existing))
            enqueue(edit)
            enqueue(create)
        }
        val client = FakeClient().apply {
            entries = listOf(existing)
            beforeSave = { if (saves.isEmpty()) throw FieldlogException.Server(413u, "too large", null) }
        }
        val model = model(client, store = store)
        model.setForeground(true)
        runCurrent()
        assertEquals(R.string.offline_sync_rejected, model.state.value.syncError)
        assertEquals(listOf(edit, create), store.pendingSaves())
        assertTrue(client.saves.isEmpty())
        model.openEditor(existing.id)
        runCurrent()
        assertNull(model.state.value.editor)
        advanceTimeBy(120_000)
        model.setForeground(false)
        model.setForeground(true)
        runCurrent()
        assertEquals(1, client.updates.size)
        model.retryPending()
        runCurrent()
        assertEquals(2, client.updates.size)
        // The confirmation may only act on the head it showed.
        model.discardPending(create.requestId)
        assertEquals(listOf(edit, create), store.pendingSaves())
        model.discardPending(edit.requestId)
        runCurrent()
        assertEquals(listOf(create.draft to create.requestId), client.saves)
        assertEquals(client.entries, store.cachedEntries())
        assertTrue(model.state.value.pending.isEmpty())
    }

    @Test
    fun foregroundRetriesTransientUploadErrorsWithBackoffButBackgroundDoesNot() = runTest {
        val save =
            PendingSave("create", null, EntryDraft("Queued", null, null), EntryPhotoEdit.Keep, EntryAudioEdit.Keep)
        val store = FakeOfflineStore().apply { enqueue(save) }
        val client = FakeClient().apply { beforeSave = { throw FieldlogException.RetryableServer(503u, "busy", null) } }
        val model = model(client, store = store)
        runCurrent()
        assertEquals(1, client.saves.size)
        model.setForeground(true)
        runCurrent()
        assertEquals(2, client.saves.size)
        advanceTimeBy(30_001)
        assertEquals(3, client.saves.size)
        advanceTimeBy(30_000)
        assertEquals(3, client.saves.size)
        advanceTimeBy(30_000)
        assertEquals(4, client.saves.size)
        model.setForeground(false)
        advanceTimeBy(150_000)
        assertEquals(4, client.saves.size)
        client.beforeSave = {}
        model.setForeground(true)
        runCurrent()
        assertEquals(List(5) { save.requestId }, client.saves.map { it.second })
        assertTrue(model.state.value.pending.isEmpty())
    }

    @Test
    fun notesUploadedInTheBackgroundAppearWhenTheAppReturns() = runTest {
        val edited = entry("edited")
        val store = FakeOfflineStore().apply {
            cacheEntries(listOf(edited))
            enqueue(
                PendingSave("create", null, EntryDraft("Queued", null, null), EntryPhotoEdit.Keep, EntryAudioEdit.Keep),
            )
            enqueue(
                PendingSave(
                    "edit",
                    edited.id,
                    EntryDraft("Edited", null, null),
                    EntryPhotoEdit.Keep,
                    EntryAudioEdit.Keep,
                    baseRevision = edited.revision,
                ),
            )
        }
        val client = FakeClient().apply {
            entries = listOf(edited)
            beforeSave = { throw FieldlogException.RetryableServer(503u, "busy", null) }
        }
        val model = model(client, store = store)
        runCurrent()
        assertEquals(listOf("create", "edit"), model.state.value.pending.map { it.requestId })
        val listed = client.listCalls

        // The background worker sends both saves through its own engine and client.
        val uploaded = entry("created")
        val revised = edited.copy(title = "Edited", revision = edited.revision + 1uL)
        store.removePending("create")
        store.removePending("edit")
        client.entries = listOf(uploaded, revised)
        model.setForeground(true)
        runCurrent()

        assertTrue(model.state.value.pending.isEmpty())
        assertEquals(listOf(uploaded, revised), model.state.value.entries)
        assertEquals(listed + 1, client.listCalls)

        // A sync that finds every queued save still waiting reads the list no more than it has to.
        model.setForeground(false)
        model.setForeground(true)
        runCurrent()
        assertEquals(listed + 1, client.listCalls)
    }

    @Test
    fun offlineDrainWaitsForRefreshAndDefersNewReadsUntilMutationFinishes() = runTest {
        val existing = entry("existing")
        val previousRead = CompletableDeferred<List<LogEntry>>()
        val saved = CompletableDeferred<Unit>()
        val client = FakeClient().apply {
            entries = listOf(existing)
            oldRead = previousRead
            beforeSave = { saved.await() }
        }
        val store = FakeOfflineStore()
        val model = model(client, store = store)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Queued while refreshing")
        model.saveEntry()
        runCurrent()
        assertEquals(1, client.listCalls)
        assertEquals(1, store.pendingSaves().size)
        assertTrue(client.saves.isEmpty())
        assertNull(model.state.value.editor)
        client.oldRead = null
        previousRead.complete(listOf(existing))
        runCurrent()
        assertEquals(1, client.saves.size)
        model.refresh()
        runCurrent()
        assertEquals(1, client.listCalls)
        saved.complete(Unit)
        runCurrent()
        assertEquals(2, client.listCalls)
        assertEquals(client.entries, store.cachedEntries())
    }

    @Test
    fun confirmedEditIsCachedAndCleanupRetryDoesNotResendItBeforeDelete() = runTest {
        val existing = entry("cached").copy(photos = listOf(PHOTO))
        val edit =
            PendingSave("edit", existing.id, EntryDraft("Edited", null, null), REMOVE_ALL_PHOTOS, EntryAudioEdit.Keep)
        val store = FakeOfflineStore().apply {
            cacheEntries(listOf(existing))
            enqueue(edit)
            failPendingRemoval = true
        }
        val client = FakeClient().apply { entries = listOf(existing) }
        val model = model(client, store = store)
        runCurrent()
        assertEquals(listOf(existing.copy(title = "Edited", photos = emptyList())), store.cachedEntries())
        assertEquals(R.string.offline_confirmed_cleanup_failed, model.state.value.syncError)
        assertEquals(listOf(edit), store.pendingSaves())

        store.failPendingRemoval = false
        model.retryPending()
        runCurrent()
        assertEquals(listOf(existing.id to edit.draft), client.updates)
        assertEquals(listOf(REMOVE_ALL_PHOTOS), client.photoEdits)
        assertTrue(model.state.value.pending.isEmpty())
        model.deleteEntry(existing.id)
        runCurrent()
        assertEquals(listOf(existing.id), client.deletes)
        assertTrue(store.cachedEntries().isEmpty())
        assertTrue(store.pendingSaves().isEmpty())
    }

    @Test
    fun switchingBackendsKeepsTheirDraftCacheAndQueueSeparateAndSetupErrorsAreVisible() = runTest {
        val oldBackend = "https://old.example"
        val newBackend = "https://new.example"
        val badBackend = "https://storage-error.example"
        val oldEntry = entry("old")
        val newEntry = entry("new")
        val oldStore = FakeOfflineStore().apply {
            cacheEntries(listOf(oldEntry))
            saveDraft(LocalDraft(null, "Old draft", "", false))
            enqueue(
                PendingSave(
                    "old-edit",
                    oldEntry.id,
                    EntryDraft("Edit", null, null),
                    EntryPhotoEdit.Keep,
                    EntryAudioEdit.Keep,
                ),
            )
        }
        val newStore = FakeOfflineStore().apply { cacheEntries(listOf(newEntry)) }
        val oldClient = FakeClient().apply {
            beforeList = { throw FieldlogException.Network("offline") }
            beforeSave = beforeList
        }
        val newClient = FakeClient().apply { beforeList = oldClient.beforeList }
        val badClient = FakeClient()
        val prefs = FakePreferences(backendOverride = oldBackend)
        val model = FieldlogViewModel(
            SavedStateHandle(),
            prefs,
            createClient = { url ->
                if (url ==
                    oldBackend
                ) {
                    oldClient
                } else if (url == newBackend) {
                    newClient
                } else {
                    badClient
                }
            },
            locationProvider = CurrentLocationProvider { EditorLocation.Unavailable },
            validate = { emptyList() },
            newId = { "request-${++nextId}" },
            createOfflineStore = { url ->
                when (url) {
                    oldBackend -> oldStore
                    newBackend -> newStore
                    else -> error("storage is inaccessible")
                }
            },
            storageDispatcher = dispatcher,
            createSyncEngine = { c, s -> FakeSyncEngine(c, s, { emptyList() }, { "request-${++nextId}" }) },
            merge = ::mergeEntriesForTests,
            classify = ::errorKindForTests,
            describe = ::errorReportForTests,
        )
        runCurrent()
        assertEquals(listOf(oldEntry), model.state.value.entries)
        model.openEditor()
        runCurrent()
        assertEquals("Old draft", model.state.value.editor?.title)
        assertEquals(R.string.offline_setup_failed, model.saveSettings(badBackend, true))
        assertTrue(badClient.closed)
        assertEquals(oldBackend, prefs.backendOverride)
        assertFalse(oldClient.closed)
        assertNull(model.saveSettings(newBackend, false))
        runCurrent()
        assertTrue(oldClient.closed)
        assertEquals(listOf(newEntry), model.state.value.entries)
        assertNull(model.state.value.editor)
        assertTrue(model.state.value.pending.isEmpty())
        assertTrue(newClient.updates.isEmpty())
        assertEquals("Old draft", oldStore.draft(null)?.title)
        assertEquals("old-edit", oldStore.pendingSaves().single().requestId)
    }

    @Test
    fun unavailableOfflineStorageDoesNotFallBackToSendingSaves() = runTest {
        val client = FakeClient()
        val model = FieldlogViewModel(
            SavedStateHandle(),
            FakePreferences(),
            { client },
            CurrentLocationProvider { EditorLocation.Unavailable },
            validate = { emptyList() },
            newId = { "request-${++nextId}" },
            createOfflineStore = { error("storage is inaccessible") },
            storageDispatcher = dispatcher,
            createSyncEngine = { c, s -> FakeSyncEngine(c, s, { emptyList() }, { "request-${++nextId}" }) },
            merge = ::mergeEntriesForTests,
            classify = ::errorKindForTests,
            describe = ::errorReportForTests,
        )
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Do not send")
        model.saveEntry()
        runCurrent()
        assertEquals(R.string.offline_setup_failed, model.state.value.refreshError)
        assertFalse(model.state.value.isBackendConfigured)
        assertNull(model.state.value.editor)
        assertTrue(client.closed)
        assertEquals(0, client.listCalls)
        assertTrue(client.saves.isEmpty())
    }

    @Test
    fun accountQueuesStayWithTheirAccountAndBackendAcrossSignOut() = runTest {
        val firstBackend = "https://first.example"
        val secondBackend = "https://second.example"
        val prefs = FakePreferences(backendOverride = firstBackend)
        val accounts = FakeAccountServices()
        val development = FakeOfflineStore().apply { enqueue(pending("development")) }
        accounts.store(firstBackend, "account-a").enqueue(pending("account-a"))
        accounts.store(firstBackend, "account-b").enqueue(pending("account-b"))
        val model = accountModel(prefs, accounts, development)
        runCurrent()
        assertEquals(listOf("development"), model.state.value.pending.map { it.title })

        model.signIn("https://identity.example/realm")
        runCurrent()
        assertTrue(model.state.value.isSignedIn)
        assertEquals("account-a", model.state.value.accountScope)
        assertEquals(listOf("account-a"), model.state.value.pending.map { it.title })

        model.signOut()
        runCurrent()
        assertFalse(model.state.value.isSignedIn)
        assertEquals(R.string.auth_sign_in_required, model.state.value.refreshError)
        assertTrue(model.state.value.pending.isEmpty())
        assertTrue(prefs.authSignInRequired)

        accounts.nextScope = "account-b"
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertEquals(listOf("account-b"), model.state.value.pending.map { it.title })
        assertNull(model.saveSettings(secondBackend, false))
        runCurrent()
        assertTrue(model.state.value.pending.isEmpty())
        assertNull(model.saveSettings(firstBackend, false))
        runCurrent()
        assertEquals(listOf("account-b"), model.state.value.pending.map { it.title })

        model.signOut()
        runCurrent()
        accounts.nextScope = "account-a"
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertEquals(listOf("account-a"), model.state.value.pending.map { it.title })
        model.signOut()
        runCurrent()
        model.useDevelopmentMode()
        runCurrent()
        assertEquals("", prefs.authIssuer)
        assertEquals(listOf("development"), model.state.value.pending.map { it.title })
    }

    @Test
    fun rejectedSessionRemainsLockedAfterReopeningAndDevelopmentModeClearsIt() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val accounts = FakeAccountServices().apply {
            scope = "account-a"
            clientFactory = { _, _ ->
                offlineClient().apply { beforeSave = { throw FieldlogException.Unauthenticated() } }
            }
        }
        val accountStore = accounts.store(backend, "account-a").apply { enqueue(pending("account-a")) }
        val development = FakeOfflineStore().apply { enqueue(pending("development")) }
        val model = accountModel(prefs, accounts, development)
        runCurrent()
        assertFalse(model.state.value.isSignedIn)
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.auth_sign_in_required, model.state.value.refreshError)
        assertTrue(prefs.authSignInRequired)
        assertEquals(listOf("account-a"), accountStore.pendingSaves().map { it.draft.title })

        val reopened = accountModel(prefs, accounts, development)
        runCurrent()
        assertEquals(AccountMode.SessionExpired, reopened.state.value.accountMode)
        assertFalse(reopened.state.value.isBackendConfigured)
        assertTrue(reopened.state.value.pending.isEmpty())
        assertTrue(reopened.state.value.entries.isEmpty())
        accountStore.cacheEntries(listOf(entry("private downloaded note")))
        assertTrue(reopened.state.value.canRemoveDownloads)
        reopened.removeDownloads()
        runCurrent()
        assertTrue(accountStore.cachedEntries().isEmpty())
        assertEquals(listOf("account-a"), accountStore.pendingSaves().map { it.draft.title })
        accounts.failSignOut = true
        reopened.useDevelopmentMode()
        runCurrent()
        assertEquals(R.string.auth_unavailable, reopened.state.value.accountError)
        assertEquals("account-a", accounts.scope)
        assertTrue(prefs.authIssuer.isNotEmpty())
        accounts.failSignOut = false
        reopened.useDevelopmentMode()
        runCurrent()
        assertNull(accounts.scope)
        assertEquals("", prefs.authIssuer)
        assertEquals(listOf("development"), reopened.state.value.pending.map { it.title })
    }

    @Test
    fun releaseIgnoresStoredOverridesAndUsesOnlyItsConfiguredAccount() = runTest {
        val backend = "https://api.example.test/v1/"
        val issuer = "https://identity.example.test"
        val preferences = FakePreferences(
            backendOverride = "https://old.example",
            authIssuer = "https://old-identity.example/realm",
            authSignInRequired = true,
        )
        val connectedUrls = mutableListOf<String>()
        val accounts = FakeAccountServices().apply {
            clientFactory = { url, _ ->
                connectedUrls.add(url)
                offlineClient()
            }
        }
        val model = accountModel(
            preferences,
            accounts,
            FakeOfflineStore(),
            deployment = AppDeployment.Release(backend, issuer),
        )
        runCurrent()
        assertEquals("", model.state.value.backendOverride)
        assertEquals(issuer, model.state.value.authIssuer)
        assertEquals(R.string.auth_sign_in_required, model.state.value.refreshError)
        assertEquals(R.string.release_backend_fixed, model.saveSettings("https://other.example", false))

        model.signIn("https://other-identity.example/realm")
        assertEquals(R.string.release_issuer_fixed, model.state.value.accountError)
        assertNull(model.saveSettings("", false))
        model.signIn(issuer)
        runCurrent()
        assertTrue(model.state.value.isSignedIn)
        assertEquals(listOf(backend), connectedUrls)

        model.signOut()
        runCurrent()
        model.useDevelopmentMode()
        assertEquals(R.string.auth_sign_in_required, model.state.value.accountError)
        assertEquals(issuer, model.state.value.authIssuer)
    }

    @Test
    fun invalidReleaseConfigurationDoesNotStartAnAnonymousConnection() = runTest {
        val model = accountModel(
            FakePreferences(backendOverride = "http://localhost:8080"),
            FakeAccountServices(),
            FakeOfflineStore(),
            deployment = AppDeployment.InvalidRelease,
        )
        runCurrent()
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.release_configuration_invalid, model.state.value.refreshError)
        assertEquals(R.string.release_configuration_invalid, model.saveSettings("", false))
        model.signIn("https://identity.example/realm")
        assertEquals(R.string.release_configuration_invalid, model.state.value.accountError)
    }

    @Test
    fun rejectedSessionClearsCredentialsWhenItsLockCannotBePersisted() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm").apply {
            failAccountSave = true
        }
        val accounts = FakeAccountServices().apply {
            scope = "account-a"
            clientFactory = { _, _ ->
                offlineClient().apply { beforeList = { throw FieldlogException.Unauthenticated() } }
            }
        }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertNull(accounts.scope)
        assertFalse(model.state.value.isAccountBusy)
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.auth_state_save_failed, model.state.value.accountError)
        val reopened = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertFalse(reopened.state.value.isBackendConfigured)
        assertEquals(R.string.auth_state_save_failed, reopened.state.value.refreshError)
    }

    @Test
    fun failedSignOutRestoresTheExistingAccount() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val accounts = FakeAccountServices().apply { scope = "account-a" }
        accounts.store(backend, "account-a").enqueue(pending("account-a"))
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        accounts.failSignOut = true
        model.signOut()
        runCurrent()
        assertEquals(R.string.auth_unavailable, model.state.value.accountError)
        assertTrue(model.state.value.isSignedIn)
        assertEquals("account-a", model.state.value.accountScope)
        assertEquals(listOf("account-a"), model.state.value.pending.map { it.title })
        assertFalse(prefs.authSignInRequired)
    }

    @Test
    fun signedInStorageFailureDoesNotFallBackToAnonymousWrites() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend)
        val accounts = FakeAccountServices().apply { failStore = true }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertTrue(model.state.value.isSignedIn)
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.offline_setup_failed, model.state.value.refreshError)
        model.openEditor()
        runCurrent()
        assertNull(model.state.value.editor)

        accounts.failStore = false
        assertNull(model.saveSettings(backend, false))
        runCurrent()
        assertTrue(model.state.value.isSignedIn)
        assertTrue(model.state.value.isBackendConfigured)
        assertEquals("account-a", model.state.value.accountScope)
    }

    @Test
    fun accountChangedDuringConnectionCannotReplayThePreviousAccountQueue() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val accounts = FakeAccountServices().apply {
            scope = "account-a"
            switchToScopeBeforeClient = "account-b"
        }
        val original = accounts.store(backend, "account-a").apply { enqueue(pending("account-a")) }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.auth_sign_in_required, model.state.value.refreshError)
        assertTrue(model.state.value.pending.isEmpty())
        assertEquals(listOf("account-a"), original.pendingSaves().map { it.draft.title })
    }

    @Test
    fun rejectedConnectionClearsCredentialsWhenItsLockCannotBePersisted() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend).apply { failRequiredSave = true }
        val cleanup = CompletableDeferred<Unit>()
        val accounts = FakeAccountServices().apply {
            rejectClient = true
            signOutGate = cleanup
        }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertTrue(model.state.value.isAccountBusy)
        cleanup.complete(Unit)
        runCurrent()
        assertNull(accounts.scope)
        assertFalse(model.state.value.isAccountBusy)
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.auth_state_save_failed, model.state.value.accountError)

        val reopened = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertFalse(reopened.state.value.isBackendConfigured)
        assertNull(accounts.scope)
    }

    @Test
    fun rejectedConnectionReportsWhenNeitherTheLockNorCredentialsCanBeCleared() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(
            backendOverride = backend,
            authIssuer = "https://identity.example/realm",
        ).apply { failRequiredSave = true }
        val accounts = FakeAccountServices().apply {
            scope = "account-a"
            rejectClient = true
            failSignOut = true
        }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertEquals("account-a", accounts.scope)
        assertFalse(model.state.value.isAccountBusy)
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.auth_lock_failed, model.state.value.accountError)
        assertEquals(R.string.auth_lock_failed, model.state.value.refreshError)
    }

    @Test
    fun rejectedBackendSwitchClearsCredentialsWhenItsLockCannotBePersisted() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val accounts = FakeAccountServices().apply { scope = "account-a" }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        prefs.failRequiredSave = true
        accounts.rejectClient = true
        assertEquals(R.string.auth_state_save_failed, model.saveSettings("https://second.example", false))
        runCurrent()
        assertNull(accounts.scope)
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.auth_state_save_failed, model.state.value.accountError)
        assertEquals(backend, prefs.backendOverride)
    }

    @Test
    fun signingOutCancelsReplayAndDoesNotApplyItsLateResultToAnotherAccount() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val response = CompletableDeferred<Unit>()
        val accounts = FakeAccountServices().apply {
            scope = "account-a"
            var first = true
            clientFactory = { _, scope ->
                offlineClient().apply {
                    if (scope == "account-a" && first) {
                        first = false
                        beforeSave = { withContext(NonCancellable) { response.await() } }
                    }
                }
            }
        }
        val accountStore = accounts.store(backend, "account-a").apply { enqueue(pending("account-a")) }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertTrue(model.state.value.isSyncing)
        model.signOut()
        runCurrent()
        accounts.nextScope = "account-b"
        model.signIn("https://identity.example/realm")
        runCurrent()
        response.complete(Unit)
        runCurrent()
        assertEquals("account-b", model.state.value.accountScope)
        assertTrue(model.state.value.entries.isEmpty())
        assertTrue(model.state.value.pending.isEmpty())
        assertEquals(listOf("account-a"), accountStore.pendingSaves().map { it.draft.title })

        model.signOut()
        runCurrent()
        accounts.nextScope = "account-a"
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertEquals(listOf("account-a"), model.state.value.pending.map { it.title })
    }

    @Test
    fun cancelledSignInAndPreferenceFailureRestoreDevelopmentData() = runTest {
        val prefs = FakePreferences(backendOverride = "https://first.example")
        val accounts = FakeAccountServices().apply { cancelSignIn = true }
        val development = FakeOfflineStore().apply { enqueue(pending("development")) }
        val model = accountModel(prefs, accounts, development)
        runCurrent()
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertNull(model.state.value.accountError)
        assertTrue(model.state.value.isBackendConfigured)
        assertEquals(listOf("development"), model.state.value.pending.map { it.title })

        model.signIn("http://identity.example/realm")
        assertEquals(R.string.auth_invalid_issuer, model.state.value.accountError)
        accounts.cancelSignIn = false
        prefs.failAccountSave = true
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertEquals(R.string.auth_state_save_failed, model.state.value.accountError)
        assertNull(accounts.scope)
        assertEquals("", prefs.authIssuer)
        assertEquals(listOf("development"), model.state.value.pending.map { it.title })

        prefs.failAccountSave = false
        assertNull(model.saveSettings("http://127.0.0.1:8080", false))
        model.signIn("https://identity.example/realm")
        assertEquals(R.string.auth_https_required, model.state.value.accountError)
    }

    @Test
    fun invalidDevelopmentTlsIsShownWithoutFallingBackToAnotherAccount() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend)
        val accounts = FakeAccountServices().apply { failDevelopmentTls = true }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()

        model.signIn("https://identity.example/realm")
        assertEquals(R.string.auth_development_tls_invalid, model.state.value.accountError)
        assertEquals("", prefs.authIssuer)
        assertNull(accounts.scope)

        accounts.failDevelopmentTls = false
        accounts.clientFactory = { _, _ -> throw DevelopmentTlsConfigurationException() }
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertEquals(R.string.auth_development_tls_invalid, model.state.value.accountError)
        assertFalse(model.state.value.isBackendConfigured)
    }

    @Test
    fun savedEditorFromAnotherAccountIsNotRestored() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val accounts = FakeAccountServices().apply { scope = "account-a" }
        val savedState = SavedStateHandle()
        val model = accountModel(prefs, accounts, FakeOfflineStore(), savedState)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Account A draft")
        runCurrent()
        assertEquals("Account A draft", accounts.store(backend, "account-a").draft(null)?.title)

        accounts.scope = "account-b"
        accounts.store(backend, "account-b").saveDraft(LocalDraft(null, "Account B draft", "", false))
        val reopened = accountModel(prefs, accounts, FakeOfflineStore(), SavedStateHandle(savedState.snapshot()))
        runCurrent()
        assertNull(reopened.state.value.editor)
        reopened.openEditor()
        runCurrent()
        assertEquals("Account B draft", reopened.state.value.editor?.title)
    }

    @Test
    fun signInScopeFailureSignsOutAndRestoresTheDevelopmentConnection() = runTest {
        val prefs = FakePreferences(backendOverride = "https://first.example")
        val accounts = FakeAccountServices().apply { scopeFailure = AuthException.Provider() }
        val development = FakeOfflineStore().apply { enqueue(pending("development")) }
        val model = accountModel(prefs, accounts, development)
        runCurrent()

        model.signIn("https://identity.example/realm")
        runCurrent()
        assertEquals(R.string.auth_provider_failed, model.state.value.accountError)
        assertNull(accounts.scope)
        assertFalse(model.state.value.isSignedIn)
        assertFalse(model.state.value.isAccountBusy)
        assertTrue(model.state.value.isBackendConfigured)
        assertEquals("", prefs.authIssuer)
        assertEquals(listOf("development"), model.state.value.pending.map { it.title })

        accounts.failSignOut = true
        model.signIn("https://identity.example/realm")
        runCurrent()
        assertEquals(R.string.auth_lock_failed, model.state.value.accountError)
        assertEquals("account-a", accounts.scope)
        assertFalse(model.state.value.isSignedIn)
        assertTrue(model.state.value.isBackendConfigured)
    }

    @Test
    fun failedSignInReportsWhenTheRestoredLockCannotBePersisted() = runTest {
        val issuer = "https://identity.example/realm"
        val prefs = FakePreferences(
            backendOverride = "https://first.example",
            authIssuer = issuer,
            authSignInRequired = true,
        ).apply { failRequiredSave = true }
        val accounts = FakeAccountServices().apply { cancelSignIn = true }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertEquals(R.string.auth_sign_in_required, model.state.value.refreshError)

        model.signIn(issuer)
        runCurrent()
        assertEquals(R.string.auth_state_save_failed, model.state.value.accountError)
        assertEquals(R.string.auth_state_save_failed, model.state.value.refreshError)
        assertFalse(model.state.value.isBackendConfigured)

        accounts.cancelSignIn = false
        accounts.scopeFailure = AuthException.Provider()
        model.signIn(issuer)
        runCurrent()
        assertEquals(R.string.auth_state_save_failed, model.state.value.accountError)
        assertNull(accounts.scope)
        assertFalse(model.state.value.isSignedIn)
        assertFalse(model.state.value.isAccountBusy)
    }

    @Test
    fun accountChangesAreBlockedByAnOpenEditorAndUnsavedSignOutIsReported() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val accounts = FakeAccountServices().apply { scope = "account-a" }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        model.openEditor()
        runCurrent()
        model.signOut()
        assertEquals(R.string.auth_busy, model.state.value.accountError)
        model.useDevelopmentMode()
        assertEquals(R.string.auth_busy, model.state.value.accountError)
        assertTrue(model.state.value.isSignedIn)
        model.dismissEditor()
        runCurrent()
        assertNull(model.state.value.editor)

        prefs.failRequiredSave = true
        model.signOut()
        runCurrent()
        assertEquals(R.string.auth_state_save_failed, model.state.value.accountError)
        assertFalse(model.state.value.isSignedIn)
        assertFalse(model.state.value.isAccountBusy)
        assertNull(accounts.scope)
        assertFalse(prefs.authSignInRequired)

        model.signOut()
        assertEquals(R.string.auth_sign_in_required, model.state.value.accountError)
    }

    @Test
    fun developmentModeReportsUnavailableAccountsAndUnsavedOrFailedRestores() = runTest {
        val backend = "https://first.example"
        val issuer = "https://identity.example/realm"
        val withoutAccounts = model(FakeClient(), FakePreferences(backendOverride = backend, authIssuer = issuer))
        runCurrent()
        assertEquals(R.string.auth_unavailable, withoutAccounts.state.value.refreshError)
        withoutAccounts.useDevelopmentMode()
        assertEquals(R.string.auth_unavailable, withoutAccounts.state.value.accountError)

        val prefs = FakePreferences(backendOverride = backend, authIssuer = issuer, authSignInRequired = true)
        val accounts = FakeAccountServices().apply { sessionFailure = AuthException.InvalidProvider() }
        val development = FakeOfflineStore()
        val model = accountModel(prefs, accounts, development)
        runCurrent()
        model.useDevelopmentMode()
        assertEquals(R.string.auth_invalid_provider, model.state.value.accountError)
        assertFalse(model.state.value.isAccountBusy)

        accounts.sessionFailure = null
        prefs.failAccountSave = true
        model.useDevelopmentMode()
        runCurrent()
        assertEquals(R.string.auth_state_save_failed, model.state.value.accountError)
        assertEquals(issuer, prefs.authIssuer)
        assertEquals(issuer, model.state.value.authIssuer)
        assertFalse(model.state.value.isAccountBusy)

        prefs.failAccountSave = false
        development.failPendingRead = true
        model.useDevelopmentMode()
        runCurrent()
        assertEquals(R.string.offline_setup_failed, model.state.value.accountError)
        assertEquals(R.string.offline_setup_failed, model.state.value.refreshError)
        assertEquals("", prefs.authIssuer)
        assertFalse(model.state.value.isBackendConfigured)
    }

    @Test
    fun accountConnectionReportsSessionAndScopeFailures() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val accounts = FakeAccountServices().apply { sessionFailure = DevelopmentTlsConfigurationException() }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertEquals(R.string.auth_development_tls_invalid, model.state.value.refreshError)
        assertFalse(model.state.value.isBackendConfigured)

        accounts.sessionFailure = AuthException.Provider()
        assertEquals(R.string.auth_provider_failed, model.saveSettings(backend, false))
        accounts.sessionFailure = IllegalStateException("keystore unavailable")
        assertEquals(R.string.auth_unavailable, model.saveSettings(backend, false))

        accounts.sessionFailure = null
        accounts.scope = "account-a"
        accounts.scopeFailure = AuthException.InvalidCallback()
        assertEquals(R.string.auth_invalid_callback, model.saveSettings(backend, false))
        accounts.scopeFailure = IllegalStateException("corrupt account state")
        assertEquals(R.string.auth_unavailable, model.saveSettings(backend, false))
        assertFalse(model.state.value.isBackendConfigured)
        assertFalse(prefs.authSignInRequired)

        accounts.scopeFailure = null
        accounts.scope = null
        assertNull(model.saveSettings(backend, false))
        assertTrue(prefs.authSignInRequired)
        assertEquals(R.string.auth_sign_in_required, model.state.value.refreshError)
        assertFalse(model.state.value.isSignedIn)
    }

    @Test
    fun failedSignOutKeepsTheAccountOnlyWhileItsScopeIsReadable() = runTest {
        val backend = "https://first.example"
        val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
        val accounts = FakeAccountServices().apply { scope = "account-a" }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        assertTrue(model.state.value.isSignedIn)

        accounts.failSignOut = true
        accounts.failStore = true
        model.signOut()
        runCurrent()
        assertEquals(R.string.auth_unavailable, model.state.value.accountError)
        assertEquals(R.string.offline_setup_failed, model.state.value.refreshError)
        assertTrue(model.state.value.isSignedIn)
        assertEquals("account-a", model.state.value.accountScope)
        assertFalse(model.state.value.isBackendConfigured)

        accounts.scopeFailure = AuthException.Provider()
        model.signOut()
        runCurrent()
        assertEquals(R.string.auth_provider_failed, model.state.value.refreshError)
        assertFalse(model.state.value.isSignedIn)
        assertNull(model.state.value.accountScope)
        assertFalse(prefs.authSignInRequired)
    }

    @Test
    fun unreadableOfflineDraftIsReportedWhenOpeningOrRestoringTheEditor() = runTest {
        val store = FakeOfflineStore()
        val savedState = SavedStateHandle()
        val model = model(offlineClient(), savedState = savedState, store = store)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Local draft")
        runCurrent()

        store.failDraftRead = true
        val restored = model(offlineClient(), savedState = SavedStateHandle(savedState.snapshot()), store = store)
        runCurrent()
        assertNull(restored.state.value.editor)
        assertEquals(R.string.offline_draft_read_failed, restored.state.value.draftOpenError)
        restored.openEditor()
        runCurrent()
        assertNull(restored.state.value.editor)
        assertEquals(R.string.offline_draft_read_failed, restored.state.value.draftOpenError)

        store.failDraftRead = false
        restored.openEditor()
        runCurrent()
        assertNull(restored.state.value.draftOpenError)
        assertEquals("Local draft", restored.state.value.editor?.title)
    }

    @Test
    fun failedDraftWritesAndDiscardsKeepTheEditorOpen() = runTest {
        val store = FakeOfflineStore()
        val model = model(offlineClient(), store = store)
        runCurrent()
        model.openEditor()
        runCurrent()
        store.failDraftWrite = true
        model.changeTitle("Unsaved")
        runCurrent()
        assertEquals(R.string.offline_draft_write_failed, model.state.value.editor?.draftError)
        assertEquals(R.string.offline_draft_write_failed, model.saveSettings("https://other.example", false))

        model.dismissEditor()
        runCurrent()
        assertEquals(R.string.offline_draft_write_failed, model.state.value.editor?.draftError)
        assertEquals(false, model.state.value.editor?.isSaving)
        store.failDraftWrite = false
        model.dismissEditor()
        runCurrent()
        assertNull(model.state.value.editor)
        assertEquals("Unsaved", store.draft(null)?.title)

        model.openEditor()
        runCurrent()
        store.failDraftRemoval = true
        model.discardDraft()
        runCurrent()
        assertEquals(R.string.offline_draft_discard_failed, model.state.value.editor?.draftError)
        assertEquals("Unsaved", model.state.value.editor?.title)
        assertEquals(false, model.state.value.editor?.isSaving)
        store.failDraftRemoval = false
        model.discardDraft()
        runCurrent()
        assertNull(model.state.value.editor)
        assertNull(store.draft(null))
    }

    @Test
    fun unreadableQueueReportsASyncErrorAndKeepsPendingSaves() = runTest {
        val store = FakeOfflineStore().apply { enqueue(pending("queued")) }
        val model = model(offlineClient(), store = store)
        runCurrent()
        assertEquals(R.string.offline_sync_network, model.state.value.syncError)

        store.failPendingRead = true
        model.retryPending()
        runCurrent()
        assertEquals(R.string.offline_queue_failed, model.state.value.syncError)
        assertFalse(model.state.value.isSyncing)
        assertEquals(listOf("queued"), model.state.value.pending.map { it.title })
    }

    @Test
    fun firstLaunchShowsWelcomeAndContinuingWithoutAccountKeepsNotesOnTheDevice() = runTest {
        val prefs = FakePreferences(developmentMode = false)
        val local = FakeLocalNotes()
        val model = accountModel(prefs, FakeAccountServices(), FakeOfflineStore(), localNotes = local)
        runCurrent()
        assertEquals(AccountMode.Welcome, model.state.value.accountMode)
        assertFalse(model.state.value.isBackendConfigured)
        assertEquals(R.string.backend_url_invalid, model.saveSettings("ftp://example.com", false))
        assertEquals(AccountMode.Welcome, model.state.value.accountMode)

        model.continueWithoutAccount()
        runCurrent()
        assertTrue(prefs.localOnly)
        assertEquals(AccountMode.Local, model.state.value.accountMode)
        model.openEditor()
        runCurrent()
        model.changeTitle("Trailhead")
        model.saveEntry()
        runCurrent()
        assertEquals(listOf("Trailhead"), local.notes.entries.map { it.title })
        assertEquals(listOf("Trailhead"), model.state.value.entries.map { it.title })

        val reopened = accountModel(prefs, FakeAccountServices(), FakeOfflineStore(), localNotes = local)
        runCurrent()
        assertEquals(AccountMode.Local, reopened.state.value.accountMode)
        assertEquals(listOf("Trailhead"), reopened.state.value.entries.map { it.title })
    }

    @Test
    fun configuredSignInWithTheDefaultBackendStartsAtWelcome() = runTest {
        for (backend in listOf("", BuildConfig.API_BASE_URL)) {
            val prefs = FakePreferences(backendOverride = backend, authIssuer = "https://identity.example/realm")
            val local = FakeLocalNotes()
            val model = accountModel(prefs, FakeAccountServices(), FakeOfflineStore(), localNotes = local)
            runCurrent()
            assertEquals(AccountMode.Welcome, model.state.value.accountMode)
            assertEquals(R.string.auth_sign_in_required, model.state.value.refreshError)
            assertFalse(prefs.authSignInRequired)

            model.continueWithoutAccount()
            runCurrent()
            assertEquals(AccountMode.Local, model.state.value.accountMode)
            val reopened = accountModel(prefs, FakeAccountServices(), FakeOfflineStore(), localNotes = local)
            runCurrent()
            assertEquals(AccountMode.Local, reopened.state.value.accountMode)
        }
    }

    @Test
    fun configuredSignInWithAnotherBackendConnectsOrReportsItsUrl() = runTest {
        val issuer = "https://identity.example/realm"
        val accounts = FakeAccountServices().apply { scope = "first" }
        val secure = FakePreferences(backendOverride = "https://first.example", authIssuer = issuer)
        val connected = accountModel(secure, accounts, FakeOfflineStore())
        runCurrent()
        assertEquals(AccountMode.SignedIn, connected.state.value.accountMode)

        val insecure = FakePreferences(backendOverride = "http://192.168.1.20:8080", authIssuer = issuer)
        val rejected = accountModel(insecure, accounts, FakeOfflineStore())
        runCurrent()
        assertEquals(R.string.auth_https_required, rejected.state.value.refreshError)
    }

    @Test
    fun cancelledSignInReturnsSilentlyToWelcome() = runTest {
        val prefs = FakePreferences(backendOverride = "https://first.example", developmentMode = false)
        val accounts = FakeAccountServices().apply { cancelSignIn = true }
        val model = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = FakeLocalNotes())
        runCurrent()
        model.signIn("https://identity.example/realm", SignInIntent.CREATE_ACCOUNT)
        runCurrent()
        assertEquals(listOf(SignInIntent.CREATE_ACCOUNT), accounts.intents)
        assertEquals(AccountMode.Welcome, model.state.value.accountMode)
        assertNull(model.state.value.accountError)
        assertFalse(model.state.value.isAccountBusy)
    }

    @Test
    fun signInLeavesDeviceNotesUntilTheDisplayedDestinationIsConfirmed() = runTest {
        val prefs =
            FakePreferences(backendOverride = "https://first.example", developmentMode = false, localOnly = true)
        val local = FakeLocalNotes().apply { notes.entries = (20 downTo 1).map { entry("local-$it") } }
        val server = FakeClient()
        val accounts = FakeAccountServices().apply { clientFactory = { _, _ -> server } }
        val model = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = local)
        runCurrent()
        assertEquals(AccountMode.Local, model.state.value.accountMode)

        model.signIn("https://identity.example/realm", SignInIntent.SIGN_IN)
        runCurrent()
        assertEquals(AccountMode.SignedIn, model.state.value.accountMode)
        val destination = checkNotNull(model.state.value.transferDestination)
        assertTrue(model.state.value.hasDeviceNotes)
        model.confirmTransfer(destination.copy(scope = "account-b"))
        model.confirmTransfer(destination.copy(backend = "https://other.example"))
        model.resumeTransfer()
        runCurrent()
        assertTrue(server.saves.isEmpty())
        assertEquals(20, local.notes.entries.size)
        model.confirmTransfer(destination)
        runCurrent()
        assertEquals((1..20).map { "local-$it" }, server.saves.map { it.second })
        assertTrue(local.notes.entries.isEmpty())
        assertTrue(model.state.value.pending.isEmpty())
        assertEquals(20, model.state.value.movedNotes)
        assertFalse(prefs.localOnly)
        assertEquals("Ada Lovelace", model.state.value.accountProfile?.displayName)
        model.clearMovedNotes()
        assertEquals(0, model.state.value.movedNotes)
    }

    @Test
    fun signingOutCancelsAConfirmationWaitingOnAnAccountRefresh() = runTest {
        val prefs = FakePreferences(backendOverride = "https://first.example", authIssuer = "https://issuer.example")
        val local = FakeLocalNotes().apply { notes.entries = listOf(entry("private")) }
        val server = FakeClient()
        val accounts = FakeAccountServices().apply {
            scope = "first"
            clientFactory = { _, _ -> server }
        }
        val model = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = local)
        runCurrent()
        server.beforeList = { awaitCancellation() }
        model.refresh()
        model.confirmTransfer(checkNotNull(model.state.value.transferDestination))
        runCurrent()
        model.signOut()
        runCurrent()
        assertEquals(AccountMode.Welcome, model.state.value.accountMode)
        assertNull(local.destination)
        assertTrue(server.saves.isEmpty())
        assertEquals(1, local.notes.entries.size)
        assertFalse(model.state.value.isTransferring)
    }

    @Test
    fun fullQueueCanDrainAfterRestartWithoutLosingTheConfirmedRemainder() = runTest {
        val prefs = FakePreferences(backendOverride = "https://first.example", authIssuer = "https://issuer.example")
        val local = FakeLocalNotes().apply { notes.entries = listOf(entry("private")) }
        val accounts = FakeAccountServices().apply { scope = "account" }
        val store = accounts.store(prefs.backendOverride, "account")
        repeat(QUEUE_LIMIT) { store.enqueue(pending("queued-$it")) }
        val model = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = local)
        runCurrent()
        model.confirmTransfer(checkNotNull(model.state.value.transferDestination))
        runCurrent()
        assertEquals(QUEUE_LIMIT, store.pendingSaves().size)
        assertTrue(model.state.value.hasDeviceNotes)
        assertEquals(0, model.state.value.movedNotes)
        val server = FakeClient()
        accounts.clientFactory = { _, _ -> server }
        val reopened = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = local)
        runCurrent()
        assertEquals(QUEUE_LIMIT + 1, server.saves.size)
        assertEquals("private", server.saves.last().second)
        assertFalse(reopened.state.value.hasDeviceNotes)
        assertTrue(store.pendingSaves().isEmpty())
    }

    @Test
    fun signingOutReleasesNotesWaitingToMoveSoTheNextAccountCanTakeThem() = runTest {
        val prefs = FakePreferences(backendOverride = "https://first.example", authIssuer = "https://issuer.example")
        val local = FakeLocalNotes().apply { notes.entries = listOf(entry("private")) }
        val accounts = FakeAccountServices().apply { scope = "first" }
        val firstStore = accounts.store(prefs.backendOverride, "first")
        repeat(QUEUE_LIMIT) { firstStore.enqueue(pending("queued-$it")) }
        val model = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = local)
        runCurrent()
        model.confirmTransfer(checkNotNull(model.state.value.transferDestination))
        runCurrent()
        assertTrue(local.destination === firstStore)

        model.signOut()
        runCurrent()
        assertEquals(AccountMode.Welcome, model.state.value.accountMode)
        assertNull(local.destination)

        val server = FakeClient()
        accounts.clientFactory = { _, _ -> server }
        accounts.nextScope = "second"
        model.signIn("https://issuer.example", SignInIntent.SIGN_IN)
        runCurrent()
        model.confirmTransfer(checkNotNull(model.state.value.transferDestination))
        runCurrent()
        assertEquals(listOf("private"), server.saves.map { it.second })
        assertEquals(QUEUE_LIMIT, firstStore.pendingSaves().size)
    }

    @Test
    fun failedTransferCanResumeAfterRestartWithoutConfirmingAnotherAccount() = runTest {
        val prefs = FakePreferences(backendOverride = "https://first.example", authIssuer = "https://issuer.example")
        val local = FakeLocalNotes().apply {
            notes.entries = listOf(entry("private"))
            failTransfer = true
        }
        val server = FakeClient()
        val accounts = FakeAccountServices().apply {
            scope = "first"
            clientFactory = { _, _ -> server }
        }
        val model = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = local)
        runCurrent()
        model.confirmTransfer(checkNotNull(model.state.value.transferDestination))
        runCurrent()
        assertEquals(R.string.transfer_failed, model.state.value.transferError)
        assertTrue(model.state.value.hasDeviceNotes)
        assertTrue(server.saves.isEmpty())
        local.failTransfer = false
        accounts.scope = "other"
        accountModel(prefs, accounts, FakeOfflineStore(), localNotes = local)
        runCurrent()
        assertTrue(server.saves.isEmpty())
        assertEquals(1, local.notes.entries.size)
        accounts.scope = "first"
        val restored = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = local)
        runCurrent()
        assertEquals(listOf("private"), server.saves.map { it.second })
        assertFalse(restored.state.value.hasDeviceNotes)
        assertNull(restored.state.value.transferError)
    }

    @Test
    fun localNotebookNeverShowsAPreTransferCacheEvenIfTheAuthoritativeReadFails() = runTest {
        val prefs =
            FakePreferences(backendOverride = "https://first.example", developmentMode = false, localOnly = true)
        val local = FakeLocalNotes().apply {
            store.cacheEntries(listOf(entry("already-moved")))
            notes.beforeList = { error("unreadable") }
        }
        val model = accountModel(prefs, FakeAccountServices(), FakeOfflineStore(), localNotes = local)
        assertTrue(model.state.value.entries.isEmpty())
        runCurrent()
        assertTrue(model.state.value.entries.isEmpty())
        assertEquals(R.string.refresh_failed, model.state.value.refreshError)
    }

    @Test
    fun eraseRefusesWrongAccountButNeverRestoresAnUnconfirmedDeletion() = runTest {
        val prefs = FakePreferences(backendOverride = "https://first.example", authIssuer = "https://identity.example")
        val server = FakeClient().apply { eraseFailure = EraseException.IdentityMismatch() }
        val accounts = FakeAccountServices().apply {
            scope = "account-a"
            clientFactory = { _, _ -> server }
        }
        val model = accountModel(prefs, accounts, FakeOfflineStore())
        runCurrent()
        model.deleteAccount()
        runCurrent()
        assertEquals(AccountMode.SignedIn, model.state.value.accountMode)
        assertEquals(R.string.erasure_identity_mismatch, model.state.value.accountError)

        server.eraseFailure = null
        server.eraseResult = EraseState.UNCONFIRMED
        model.deleteAccount()
        runCurrent()
        assertEquals(EraseState.UNCONFIRMED, model.state.value.erasure)
        assertNull(model.state.value.accountScope)
        assertFalse(model.state.value.isSignedIn)
        assertFalse(model.state.value.isBackendConfigured)
        val opens = accounts.storeOpens
        accounts.hasErasure = true
        accounts.recovery = { throw EraseException.IdentityMismatch() }
        model.confirmErasureRetry()
        runCurrent()
        assertEquals(R.string.erasure_retry_mismatch, model.state.value.accountError)
        assertEquals(EraseState.UNCONFIRMED, model.state.value.erasure)
        assertNull(model.state.value.accountScope)
        accounts.recovery = { EraseState.COMPLETE }
        model.checkAccountErasure()
        runCurrent()
        assertEquals(listOf(true, false), accounts.recoveryConfirmations)
        assertEquals(2, server.eraseCalls)
        assertEquals(opens, accounts.storeOpens)
        assertEquals(EraseState.COMPLETE, model.state.value.erasure)
        model.finishErasure()
        assertNull(model.state.value.erasure)
        assertTrue(prefs.authSignInRequired)
        assertEquals(AccountMode.Welcome, model.state.value.accountMode)
    }

    @Test
    fun recoveryPrecedesExpiredCacheGuestModeAndReplayEvenWhenACleanupStepFails() = runTest {
        val prefs = FakePreferences(
            authIssuer = "https://identity.example",
            backendOverride = "https://first.example",
            authSignInRequired = true,
            expiredAccountScope = "account-a",
            localOnly = true,
        )
        val accounts = FakeAccountServices().apply {
            scope = "account-a"
            hasErasure = true
            clientFactory = { _, _ -> error("must not restore account") }
        }
        for (status in listOf(EraseState.CREDENTIAL_FAILURE, EraseState.FILE_FAILURE, EraseState.PROVIDER_PENDING)) {
            val gate = CompletableDeferred<EraseState>()
            accounts.recovery = { gate.await() }
            val model = accountModel(prefs, accounts, FakeOfflineStore(), localNotes = FakeLocalNotes())
            runCurrent()
            assertTrue(model.state.value.checkingErasure)
            assertFalse(model.state.value.isBackendConfigured)
            gate.complete(status)
            runCurrent()
            assertEquals(status, model.state.value.erasure)
            assertTrue(model.state.value.entries.isEmpty())
            assertNull(model.state.value.accountScope)
            assertEquals(0, accounts.storeOpens)
            accounts.recovery = { throw EraseException.Storage() }
            model.checkAccountErasure()
            runCurrent()
            assertEquals(EraseState.UNCONFIRMED, model.state.value.erasure)
            assertEquals(0, accounts.storeOpens)
            assertFalse(accounts.recoveryConfirmations.contains(true))
        }
    }

    @Test
    fun onlyTheDeviceNotebookDeletesPermanently() {
        for (mode in AccountMode.entries) {
            val expected = if (mode == AccountMode.Local) {
                R.string.delete_local_entry_confirmation
            } else {
                R.string.delete_entry_confirmation
            }
            assertEquals(expected, mode.deleteConfirmation())
        }
    }

    @Test
    fun theLanguageLinkNeedsAndroid13() {
        assertFalse(hasAppLanguageSettings(sdk = 32))
        assertTrue(hasAppLanguageSettings(sdk = 33))
    }

    @Test
    fun appearanceFollowsTheSystemUntilChosen() {
        assertEquals(AppAppearance.System, AppAppearance.fromStored(null))
        assertEquals(AppAppearance.System, AppAppearance.fromStored("sepia"))
        for (choice in AppAppearance.entries) assertEquals(choice, AppAppearance.fromStored(choice.storedValue))
        assertTrue(AppAppearance.System.isDark(systemDark = true))
        assertFalse(AppAppearance.System.isDark(systemDark = false))
        assertTrue(AppAppearance.Dark.isDark(systemDark = false))
        assertFalse(AppAppearance.Light.isDark(systemDark = true))
    }

    @Test
    fun appearanceAppliesAtOnceAndSurvivesRestart() {
        runTest(dispatcher) {
            val prefs = FakePreferences()
            val model = model(FakeClient(), prefs)
            model.setAppearance(AppAppearance.Dark)
            assertEquals(AppAppearance.Dark, model.appearance.value)
            assertEquals(AppAppearance.Dark, model(FakeClient(), prefs).appearance.value)
            runCurrent()
        }
    }

    @Test
    fun loadMapsByDefaultPersistsAcrossConnectionChanges() {
        runTest(dispatcher) {
            val prefs = FakePreferences()
            val model = model(FakeClient(), prefs)
            runCurrent()
            assertFalse(model.state.value.loadMapsByDefault)
            model.setLoadMapsByDefault(true)
            assertTrue(model.state.value.loadMapsByDefault)
            assertTrue(prefs.loadMapsByDefault)
            assertNull(model.saveSettings("https://other.example", false))
            runCurrent()
            assertTrue(model.state.value.loadMapsByDefault)
        }
    }

    @Test
    fun entryPhotoCacheReusesBytesAndEvictsOnConnectionChange() {
        runTest(dispatcher) {
            val bytes = byteArrayOf(1, 2, 3, 4)
            val client = FakeClient().apply { readPhoto = { bytes } }
            val model = model(client, FakePreferences())
            runCurrent()
            assertTrue(bytes.contentEquals(model.loadEntryPhoto("entry-1", PHOTO.id)))
            assertTrue(bytes.contentEquals(model.loadEntryPhoto("entry-1", PHOTO.id)))
            assertEquals(listOf("entry-1" to PHOTO.id), client.photoReads)
            assertNull(model.saveSettings("https://other.example", false))
            runCurrent()
            assertTrue(bytes.contentEquals(model.loadEntryPhoto("entry-1", PHOTO.id)))
            assertEquals(listOf("entry-1" to PHOTO.id, "entry-1" to PHOTO.id), client.photoReads)
        }
    }

    @Test
    fun editorCanRecaptureAttachedLocation() {
        runTest(dispatcher) {
            val fixes = ArrayDeque(
                listOf(
                    EditorLocation.Attached(EntryLocation(60.1, 24.9)),
                    EditorLocation.Attached(EntryLocation(61.5, 23.7)),
                ),
            )
            val model = model(
                FakeClient(),
                FakePreferences(attachLocationByDefault = true),
                provider = CurrentLocationProvider { fixes.removeFirst() },
            )
            runCurrent()
            model.openEditor()
            runCurrent()
            val editorId = checkNotNull(model.state.value.editor).id
            assertFalse(model.requestLocation(editorId, hasPermission = true))
            runCurrent()
            assertEquals(EditorLocation.Attached(EntryLocation(60.1, 24.9)), model.state.value.editor?.location)
            assertFalse(model.requestLocation(editorId, hasPermission = true))
            runCurrent()
            assertEquals(EditorLocation.Attached(EntryLocation(61.5, 23.7)), model.state.value.editor?.location)
        }
    }

    private fun FieldlogViewModel.selectPhoto(jpeg: ByteArray) {
        val editorId = checkNotNull(state.value.editor).id
        assertTrue(beginPhotoSelection(editorId))
        finishPhotoSelection(editorId) { jpeg }
    }

    private fun SavedStateHandle.snapshot() = keys().associateWith { get<Any?>(it) }

    private fun accountModel(
        prefs: FakePreferences,
        accounts: FakeAccountServices,
        development: FakeOfflineStore,
        savedState: SavedStateHandle = SavedStateHandle(),
        deployment: AppDeployment = AppDeployment.Development,
        localNotes: FakeLocalNotes? = null,
    ) = FieldlogViewModel(
        savedState,
        prefs,
        createClient = { offlineClient() },
        locationProvider = CurrentLocationProvider { EditorLocation.Unavailable },
        validate = { emptyList() },
        newId = { "request-${++nextId}" },
        createOfflineStore = { development },
        storageDispatcher = dispatcher,
        accountServices = accounts,
        deployment = deployment,
        localNotes = localNotes,
        createSyncEngine = { c, s -> FakeSyncEngine(c, s, { emptyList() }, { "request-${++nextId}" }) },
        merge = ::mergeEntriesForTests,
        classify = ::errorKindForTests,
        describe = ::errorReportForTests,
    )

    @Test
    fun typedTagsBecomeNormalizedChipsThatSaveWithTheNote() = runTest {
        val client = FakeClient()
        val model = model(client)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Tagged note")

        model.changeTagInput("  Birds ")
        assertEquals(emptyList<String>(), model.state.value.editor?.tags)
        model.commitTagInput()
        assertEquals(listOf("birds"), model.state.value.editor?.tags)
        assertEquals("", model.state.value.editor?.tagInput)

        model.changeTagInput("Owls, BIRDS,  For")
        assertEquals(listOf("birds", "owls"), model.state.value.editor?.tags)
        assertEquals("For", model.state.value.editor?.tagInput)
        model.addTag("forest")
        assertEquals(listOf("birds", "owls", "forest"), model.state.value.editor?.tags)
        assertEquals("", model.state.value.editor?.tagInput)

        model.removeTag("owls")
        assertEquals(listOf("birds", "forest"), model.state.value.editor?.tags)
        model.changeTagInput("Lake")
        model.saveEntry()
        runCurrent()

        assertEquals(listOf("birds", "forest", "lake"), client.saves.single().first.tags)
        assertEquals(listOf("birds", "forest", "lake"), model.state.value.entries.single().tags)
        assertNull(model.state.value.editor)
    }

    @Test
    fun rejectedTagsStayInTheFieldWithTheirIssue() = runTest {
        val client = FakeClient()
        val model = model(client)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("Tag limits")

        val longTag = "x".repeat(MAX_TAG_CHARS + 1)
        model.changeTagInput("ok, $longTag, later")
        assertEquals(listOf("ok"), model.state.value.editor?.tags)
        assertEquals("$longTag, later", model.state.value.editor?.tagInput)
        assertEquals(DraftIssue.INVALID_TAG, model.state.value.editor?.tagIssue)
        model.saveEntry()
        runCurrent()
        assertTrue(client.saves.isEmpty())

        model.changeTagInput("two")
        assertNull(model.state.value.editor?.tagIssue)
        model.commitTagInput()
        model.addTag("three")
        assertEquals(listOf("ok", "two", "three"), model.state.value.editor?.tags)
        model.changeTagInput("four,")
        assertEquals(DraftIssue.TOO_MANY_TAGS, model.state.value.editor?.tagIssue)
        assertEquals("four,", model.state.value.editor?.tagInput)
        assertEquals(listOf("ok", "two", "three"), model.state.value.editor?.tags)

        model.removeTag("two")
        assertNull(model.state.value.editor?.tagIssue)
        model.commitTagInput()
        assertEquals("", model.state.value.editor?.tagInput)
        assertEquals(listOf("ok", "three", "four"), model.state.value.editor?.tags)
    }

    @Test
    fun tagsSurviveClosingAndReopeningTheEditorThroughTheLocalDraft() = runTest {
        val existing = entry("existing").copy(tags = listOf("birds", "lake"))
        val client = offlineClient()
        val store = FakeOfflineStore().apply { cacheEntries(listOf(existing)) }
        val model = model(client, store = store)
        runCurrent()
        model.openEditor()
        runCurrent()
        model.changeTitle("New note")
        model.changeTagInput("Moss,")
        runCurrent()
        model.dismissEditor()
        runCurrent()
        assertNull(model.state.value.editor)
        assertEquals(listOf("moss"), store.draft(null)?.tags)
        model.openEditor()
        runCurrent()
        assertEquals(listOf("moss"), model.state.value.editor?.tags)
        model.dismissEditor()
        runCurrent()

        model.openEditor(existing.id)
        runCurrent()
        assertEquals(listOf("birds", "lake"), model.state.value.editor?.tags)
        model.removeTag("lake")
        runCurrent()
        model.dismissEditor()
        runCurrent()
        assertEquals(listOf("birds"), store.draft(existing.id)?.tags)
        model.openEditor(existing.id)
        runCurrent()
        assertEquals(listOf("birds"), model.state.value.editor?.tags)
    }

    @Test
    fun editTagsSurviveProcessDeathAndReachTheQueuedSave() = runTest {
        val existing = entry("existing").copy(tags = listOf("birds", "lake"))
        val store = FakeOfflineStore().apply { cacheEntries(listOf(existing)) }
        val savedState = SavedStateHandle()
        val model = model(offlineClient(), savedState = savedState, store = store)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.removeTag("lake")
        model.changeTagInput("fore")
        runCurrent()

        val restored = model(offlineClient(), savedState = savedState, store = store)
        runCurrent()
        assertEquals(listOf("birds"), restored.state.value.editor?.tags)
        assertEquals("fore", restored.state.value.editor?.tagInput)
        restored.changeTagInput("forest,")
        restored.saveEntry()
        runCurrent()
        assertEquals(listOf("birds", "forest"), store.pendingSaves().single().draft.tags)
        assertNull(restored.state.value.editor)
        assertNull(savedState.get<String>("editorTagInput"))
    }

    @Test
    fun aPickedObservationTimeSavesWithTheNoteAndAnUntouchedOneSendsNull() = runTest {
        val picked = Instant.parse("2026-05-01T06:30:00Z")
        val existing = entry("existing").copy(title = "Existing")
        val client = FakeClient().apply { entries = listOf(existing) }
        val savedState = SavedStateHandle()
        val model = model(client, savedState = savedState)
        runCurrent()

        model.openEditor()
        runCurrent()
        model.changeTitle("Untouched")
        model.saveEntry()
        runCurrent()
        assertNull(client.saves.single().first.observedAt)

        model.openEditor()
        runCurrent()
        model.changeTitle("Picked")
        model.changeObservedAt(picked)
        val restored = model(client, savedState = savedState)
        runCurrent()
        assertEquals(picked, restored.state.value.editor?.observedAt)
        model.changeObservedAt(null)
        model.changeObservedAt(picked)
        model.saveEntry()
        runCurrent()
        assertEquals(picked, client.saves.last().first.observedAt)
        assertNull(savedState.get<Long>("editorObservedAtMillis"))

        model.openEditor(existing.id)
        runCurrent()
        model.changeNote("Same time")
        model.saveEntry()
        runCurrent()
        assertNull(client.updates.single().second.observedAt)
    }

    @Test
    fun queuedOfflineEditsCarryThePickedObservationTime() = runTest {
        val picked = Instant.parse("2026-04-30T18:15:00Z")
        val existing = entry("existing")
        val store = FakeOfflineStore().apply { cacheEntries(listOf(existing)) }
        val model = model(offlineClient(), store = store)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.changeObservedAt(picked)
        model.saveEntry()
        runCurrent()
        val queued = store.pendingSaves().single()
        assertEquals(existing.id, queued.entryId)
        assertEquals(picked, queued.draft.observedAt)
    }

    @Test
    fun aNewNoteRequestWaitsForTheNotebookAndOpensTheEditor() = runTest {
        val model = model(FakeClient(), store = FakeOfflineStore())
        model.requestNewNote()
        assertTrue(model.state.value.isConnecting)
        assertNull(model.state.value.editor)
        runCurrent()
        val editor = model.state.value.editor
        assertNotNull(editor)
        assertFalse(checkNotNull(editor).isEditing)

        model.changeTitle("Keep me")
        model.requestNewNote()
        runCurrent()
        assertEquals("Keep me", model.state.value.editor?.title)
    }

    @Test
    fun aNewNoteRequestOnTheWelcomeScreenOpensTheDeviceNotebook() = runTest {
        val prefs = FakePreferences(developmentMode = false)
        val model = accountModel(prefs, FakeAccountServices(), FakeOfflineStore(), localNotes = FakeLocalNotes())
        runCurrent()
        assertEquals(AccountMode.Welcome, model.state.value.accountMode)

        model.requestNewNote()
        runCurrent()
        assertTrue(prefs.localOnly)
        assertEquals(AccountMode.Local, model.state.value.accountMode)
        assertNotNull(model.state.value.editor)
        assertFalse(checkNotNull(model.state.value.editor).isEditing)
    }

    @Test
    fun anOfflineDeleteIsQueuedAndHidesTheNoteWithoutUndo() = runTest {
        val existing = entry("existing")
        val client = FakeClient().apply {
            entries = listOf(existing)
            beforeDelete = { throw FieldlogException.Network("offline") }
        }
        val store = FakeOfflineStore()
        val model = model(client, store = store)
        runCurrent()
        assertEquals(listOf(existing), model.state.value.entries)

        model.deleteEntry(existing.id)
        runCurrent()
        assertTrue(model.state.value.entries.isEmpty())
        val queued = store.pendingSaves().single()
        assertTrue(queued.isDelete)
        assertEquals(existing.revision, queued.baseRevision)
        assertEquals(listOf(true), model.state.value.pending.map { it.isDelete })
        assertEquals(setOf(existing.id), model.state.value.pendingDeleteIds)
        assertNull(model.state.value.undoDeletion)
        assertNull(model.state.value.deleteError)
        assertNull(model.state.value.deletingId)
        assertEquals(R.string.entry_delete_queued, model.state.value.statusMessage)

        model.refresh()
        runCurrent()
        assertTrue(model.state.value.entries.isEmpty())
    }

    @Test
    fun deletingANoteWithAQueuedEditLeavesOneQueuedDelete() = runTest {
        val existing = entry("existing").copy(revision = 4uL)
        val store = FakeOfflineStore().apply { cacheEntries(listOf(existing)) }
        val client = offlineClient().apply { beforeDelete = { throw FieldlogException.Network("offline") } }
        val model = model(client, store = store)
        runCurrent()
        model.openEditor(existing.id)
        runCurrent()
        model.changeNote("Queued edit")
        model.saveEntry()
        runCurrent()
        assertTrue(model.state.value.hasPendingEdit(existing.id))

        model.deleteEntry(existing.id)
        runCurrent()
        val queued = store.pendingSaves().single()
        assertTrue(queued.isDelete)
        assertEquals(existing.id, queued.entryId)
        assertEquals(4uL, queued.baseRevision)
        assertEquals(listOf(true), model.state.value.pending.map { it.isDelete })
        assertTrue(model.state.value.entries.none { it.id == existing.id })
    }

    @Test
    fun syncedDeletesLeaveTheListAndTheQueue() = runTest {
        val existing = entry("existing")
        val other = entry("other")
        var offline = true
        val client = FakeClient().apply {
            entries = listOf(existing, other)
            beforeDelete = { if (offline) throw FieldlogException.Network("offline") }
        }
        val store = FakeOfflineStore()
        val model = model(client, store = store)
        runCurrent()
        model.deleteEntry(existing.id)
        runCurrent()
        assertEquals(listOf(other), model.state.value.entries)

        offline = false
        model.retryPending()
        runCurrent()
        assertTrue(model.state.value.pending.isEmpty())
        assertEquals(listOf(other), model.state.value.entries)
        assertEquals(listOf(other), client.entries)
        model.refresh()
        runCurrent()
        assertEquals(listOf(other), model.state.value.entries)
    }

    @Test
    fun aDeleteConflictCanOnlyKeepTheServerNote() = runTest {
        val existing = entry("existing")
        var failure: Exception? = FieldlogException.Network("offline")
        val client = FakeClient().apply {
            entries = listOf(existing)
            beforeDelete = { failure?.let { throw it } }
        }
        val store = FakeOfflineStore()
        val model = model(client, store = store)
        runCurrent()
        model.deleteEntry(existing.id)
        runCurrent()

        failure = FieldlogException.Conflict("revision 2")
        model.retryPending()
        runCurrent()
        model.refresh()
        runCurrent()
        val requestId = model.state.value.conflicts.keys.single()
        assertEquals(true, model.state.value.conflicts[requestId]?.isDelete)
        assertEquals(existing, model.state.value.conflictServerEntries[requestId])
        assertTrue(model.state.value.entries.isEmpty())

        for (decision in listOf(ConflictDecision.Revise, ConflictDecision.Copy)) {
            model.resolveConflict(requestId, decision, existing.revision, existing.title, "")
            runCurrent()
            assertEquals(setOf(requestId), model.state.value.conflicts.keys)
            assertTrue(store.pendingSaves().single().isDelete)
        }

        model.resolveConflict(requestId, ConflictDecision.KeepServer, existing.revision, "", "")
        runCurrent()
        assertTrue(model.state.value.conflicts.isEmpty())
        assertTrue(model.state.value.pending.isEmpty())
        assertEquals(listOf(existing), model.state.value.entries)
    }

    private fun model(
        client: FakeClient,
        prefs: FakePreferences = FakePreferences(),
        savedState: SavedStateHandle = SavedStateHandle(),
        provider: CurrentLocationProvider = CurrentLocationProvider { EditorLocation.Unavailable },
        store: FakeOfflineStore? = null,
        wrapEngine: (FieldlogSyncEngine) -> FieldlogSyncEngine = { it },
    ) = FieldlogViewModel(
        savedState,
        prefs,
        createClient = { url -> if (url == "https://") throw FieldlogException.InvalidInput("no host") else client },
        locationProvider = provider,
        validate = { draft -> if (draft.title.isBlank()) listOf(DraftIssue.EMPTY_TITLE) else emptyList() },
        newId = { "request-${++nextId}" },
        createOfflineStore = store?.let { { _ -> it } },
        storageDispatcher = dispatcher,
        createSyncEngine = { c, s ->
            wrapEngine(
                FakeSyncEngine(
                    c,
                    s,
                    { draft -> if (draft.title.isBlank()) listOf(DraftIssue.EMPTY_TITLE) else emptyList() },
                    { "request-${++nextId}" },
                ),
            )
        },
        merge = ::mergeEntriesForTests,
        classify = ::errorKindForTests,
        describe = ::errorReportForTests,
        photoLimit = { MAX_PHOTOS },
        normalizeTag = ::normalizedTagForTests,
        tagLimit = { MAX_TAGS },
        inspectAudio = ::inspectAudioForTests,
        audioLimit = { MAX_AUDIO_SECONDS },
    )

    private class FakeOfflineStore : OfflineFieldlogStore {
        private val drafts = mutableMapOf<String?, LocalDraft>()
        private val pending = mutableListOf<PendingSave>()
        private var entries = emptyList<LogEntry>()
        var failEnqueue = false
        var failPendingRemoval = false
        var failPendingRead = false
        var failDraftRead = false
        var failDraftWrite = false
        var failDraftRemoval = false
        override fun draft(entryId: String?): LocalDraft? {
            check(!failDraftRead)
            return drafts[entryId]
        }
        override fun saveDraft(draft: LocalDraft) {
            check(!failDraftWrite)
            drafts[draft.entryId] = draft
        }
        override fun removeDraft(entryId: String?) {
            check(!failDraftRemoval)
            drafts.remove(entryId)
        }
        override fun enqueue(save: PendingSave) {
            check(!failEnqueue)
            if (save.entryId != null && pending.any { it.entryId == save.entryId && it.isDelete }) {
                throw OfflineException.AlreadyPending()
            }
            check(save.entryId == null || pending.none { it.entryId == save.entryId })
            pending.add(save)
            drafts.remove(save.entryId)
        }
        override fun enqueueDelete(entryId: String, baseRevision: ULong?) {
            check(!failEnqueue)
            if (pending.any { it.entryId == entryId && it.isDelete }) throw OfflineException.AlreadyPending()
            val edit = pending.find { it.entryId == entryId }
            val title = edit?.draft?.title ?: entries.find { it.id == entryId }?.title.orEmpty()
            pending.removeAll { it.entryId == entryId }
            drafts.remove(entryId)
            entries = entries.filterNot { it.id == entryId }
            pending.add(
                PendingSave(
                    requestId = "delete-$entryId",
                    entryId = entryId,
                    draft = EntryDraft(title, null, null),
                    photo = EntryPhotoEdit.Keep,
                    audio = EntryAudioEdit.Keep,
                    baseRevision = edit?.baseRevision ?: baseRevision,
                    isDelete = true,
                ),
            )
        }
        override fun replacePending(requestId: String, save: PendingSave) {
            check(!failEnqueue)
            pending[pending.indexOfFirst { it.requestId == requestId }] = save
        }
        override fun pendingSaves(): List<PendingSave> {
            check(!failPendingRead)
            return pending.toList()
        }
        override fun removePending(requestId: String) {
            check(!failPendingRemoval)
            pending.removeAll { it.requestId == requestId }
        }
        override fun cachedEntries() = entries
        override fun cacheEntries(entries: List<LogEntry>) {
            this.entries = entries.toList()
        }
        override fun mergeCachedEntries(saved: List<LogEntry>, removedIds: List<String>) {
            entries = mergeEntriesForTests(entries, saved, removedIds)
        }
    }

    private class FakePreferences(
        override var backendOverride: String = "",
        override var attachLocationByDefault: Boolean = false,
        override var loadMapsByDefault: Boolean = false,
        override var authIssuer: String = "",
        override var authSignInRequired: Boolean = false,
        override var developmentMode: Boolean = true,
        override var localOnly: Boolean = false,
        override var expiredAccountScope: String = "",
    ) : FieldlogPreferences {
        private var target: Pair<String, String>? = null
        override val downloadTarget get() = target
        override fun saveDownloadTarget(target: Pair<String, String>?) {
            this.target = target
        }
        override fun saveLoadMapsByDefault(enabled: Boolean) {
            loadMapsByDefault = enabled
        }
        override var appearance = AppAppearance.System
            private set
        override fun saveAppearance(appearance: AppAppearance) {
            this.appearance = appearance
        }
        var failAccountSave = false
        var failRequiredSave = false

        override fun saveLocalOnly(enabled: Boolean): Boolean {
            localOnly = enabled
            return true
        }

        override fun saveDevelopmentMode(enabled: Boolean): Boolean {
            developmentMode = enabled
            return true
        }

        override fun saveExpiredAccountScope(scope: String): Boolean {
            expiredAccountScope = scope
            return true
        }

        override fun save(backendOverride: String, attachLocationByDefault: Boolean) {
            this.backendOverride = backendOverride
            this.attachLocationByDefault = attachLocationByDefault
        }

        override fun saveAccount(issuer: String, signInRequired: Boolean): Boolean {
            if (failAccountSave || (signInRequired && failRequiredSave)) return false
            authIssuer = issuer
            authSignInRequired = signInRequired
            return true
        }
    }

    private class FakeAccountServices : AccountServices {
        var scope: String? = null
        var nextScope = "account-a"
        var cancelSignIn = false
        var failSignOut = false
        var failStore = false
        var failDevelopmentTls = false
        var sessionFailure: Exception? = null
        var scopeFailure: Exception? = null
        var hasErasure = false
        var recovery: suspend () -> EraseState = { EraseState.NONE }
        override fun erasurePending() = hasErasure
        var storeOpens = 0

        val recoveryConfirmations = mutableListOf<Boolean>()
        override suspend fun resumeErasure(issuer: String, url: String, confirmResend: Boolean): EraseState {
            recoveryConfirmations += confirmResend
            return recovery()
        }
        var rejectClient = false
        var signOutGate: CompletableDeferred<Unit>? = null
        var switchToScopeBeforeClient: String? = null
        var clientFactory: (String, String) -> FakeClient = { _, _ -> offlineClient() }
        val intents = mutableListOf<SignInIntent>()
        private val stores = mutableMapOf<Pair<String, String>, FakeOfflineStore>()

        fun store(backend: String, scope: String): FakeOfflineStore =
            stores.getOrPut(backend to scope) { FakeOfflineStore() }

        override fun createSession(issuer: String): AccountSession {
            if (failDevelopmentTls) throw DevelopmentTlsConfigurationException()
            sessionFailure?.let { throw it }
            return object : AccountSession {
                override fun accountScope(): String {
                    scopeFailure?.let { throw it }
                    return scope ?: throw AuthException.NotSignedIn()
                }
                override fun accountProfile() = AccountProfile("Ada Lovelace", "ada@example.com")
                override fun accountManagementUrl(): String? = "$issuer/account"
                override suspend fun signIn(intent: SignInIntent) {
                    intents.add(intent)
                    if (cancelSignIn) throw AuthException.Cancelled()
                    scope = nextScope
                }
                override suspend fun signOut() {
                    if (failSignOut) throw AuthException.Platform()
                    signOutGate?.await()
                    scope = null
                }
                override fun close() = Unit
            }
        }

        override fun createClient(url: String, session: AccountSession, scope: String): EntryClient {
            switchToScopeBeforeClient?.let { this.scope = it }
            if (rejectClient || session.accountScope() != scope) throw FieldlogException.Unauthenticated()
            return clientFactory(url, scope)
        }

        override fun createStore(url: String, scope: String): OfflineFieldlogStore {
            storeOpens++
            check(!failStore)
            return store(url, scope)
        }
    }

    /** A device notebook backed by a [FakeClient] whose entries are the local notes, newest first. */
    private class FakeLocalNotes : LocalNotes {
        val notes = FakeClient()
        val store = FakeOfflineStore()

        var destination: OfflineFieldlogStore? = null
        var failTransfer = false

        override fun createClient(): LocalEntryClient = object : LocalEntryClient, EntryClient by notes {
            override fun confirmTransfer(store: OfflineFieldlogStore): Int {
                check(destination == null || destination === store)
                destination = store
                return moveTo(store)
            }

            override fun moveTo(store: OfflineFieldlogStore): Int {
                if (destination !== store) return 0
                check(!failTransfer)
                var moved = 0
                while (store.pendingSaves().size < QUEUE_LIMIT) {
                    val oldest = notes.entries.lastOrNull() ?: break
                    store.enqueue(
                        PendingSave(
                            oldest.id,
                            null,
                            EntryDraft(oldest.title, oldest.note, null),
                            EntryPhotoEdit.Keep,
                            EntryAudioEdit.Keep,
                        ),
                    )
                    notes.entries = notes.entries.dropLast(1)
                    moved++
                }
                if (notes.entries.isEmpty()) destination = null
                return moved
            }

            override fun releaseTransfer(store: OfflineFieldlogStore) {
                if (destination === store) destination = null
            }
            override fun close() = Unit
        }

        override fun createStore(): OfflineFieldlogStore = store
    }

    private class FakeClient : AccountClient {
        var oldRead: CompletableDeferred<List<LogEntry>>? = null
        var entries = emptyList<LogEntry>()
        var beforeSave: suspend () -> Unit = {}
        var beforeList: suspend () -> Unit = {}
        var beforeDelete: suspend () -> Unit = {}
        var listCalls = 0
        var closed = false
        val saves = mutableListOf<Pair<EntryDraft, String>>()
        val updates = mutableListOf<Pair<String, EntryDraft>>()
        val baseRevisions = mutableListOf<ULong?>()
        val updateRequests = mutableListOf<String>()
        override suspend fun updateEntryWithRequest(
            id: String,
            draft: EntryDraft,
            photo: EntryPhotoEdit,
            audio: EntryAudioEdit,
            baseRevision: ULong?,
            requestId: String,
        ): LogEntry {
            updateRequests += requestId
            return updateEntryWithMedia(id, draft, photo, audio, baseRevision)
        }
        val savePhotos = mutableListOf<List<ByteArray>>()
        val saveAudio = mutableListOf<ByteArray?>()
        val photoEdits = mutableListOf<EntryPhotoEdit>()
        val audioEdits = mutableListOf<EntryAudioEdit>()
        val photoReads = mutableListOf<Pair<String, String>>()
        val deletes = mutableListOf<String>()
        var trash = emptyList<LogEntry>()
        var readPhoto: suspend (String) -> ByteArray = { error("Unexpected photo read") }
        val audioReads = mutableListOf<Pair<String, String>>()
        var readAudio: suspend (String) -> ByteArray = { error("Unexpected audio read") }
        var eraseFailure: Exception? = null
        var eraseResult = EraseState.COMPLETE
        var eraseCalls = 0

        override suspend fun eraseAccount(): EraseState {
            eraseCalls++
            eraseFailure?.let { throw it }
            return eraseResult
        }

        override suspend fun listEntries(): List<LogEntry> {
            listCalls++
            beforeList()
            return oldRead?.let { read -> withContext(NonCancellable) { read.await() } } ?: entries
        }

        override suspend fun saveEntryWithMedia(
            draft: EntryDraft,
            requestId: String,
            jpegs: List<ByteArray>,
            audio: ByteArray?,
        ): LogEntry {
            saves.add(draft to requestId)
            savePhotos.add(jpegs)
            saveAudio.add(audio)
            beforeSave()
            val entry = entry(requestId).copy(
                title = draft.title,
                note = draft.note,
                location = draft.location,
                photos = jpegs.map(::savedPhoto),
                tags = draft.tags,
                audio = audio?.let(::savedAudio),
            )
            entries = listOf(entry) + entries
            return entry
        }

        override suspend fun updateEntryWithMedia(
            id: String,
            draft: EntryDraft,
            photo: EntryPhotoEdit,
            audio: EntryAudioEdit,
            baseRevision: ULong?,
        ): LogEntry {
            updates.add(id to draft)
            photoEdits.add(photo)
            audioEdits.add(audio)
            baseRevisions.add(baseRevision)
            beforeSave()
            val original = entries.single { it.id == id }
            if (baseRevision != null && baseRevision != original.revision) {
                throw FieldlogException.Conflict("revision ${original.revision}")
            }
            val photos = when (photo) {
                EntryPhotoEdit.Keep -> original.photos

                is EntryPhotoEdit.Change ->
                    photo.keepPhotoIds.mapNotNull { photoId -> original.photos.find { it.id == photoId } } +
                        photo.add.map(::savedPhoto)
            }
            val updated = original.copy(
                title = draft.title,
                note = draft.note,
                location = draft.location,
                photos = photos,
                tags = draft.tags,
                audio = when (audio) {
                    EntryAudioEdit.Keep -> original.audio
                    EntryAudioEdit.Remove -> null
                    is EntryAudioEdit.Replace -> savedAudio(audio.clip)
                },
            )
            entries = entries.map { if (it.id == id) updated else it }
            return updated
        }

        override suspend fun entryPhoto(entryId: String, photoId: String): ByteArray {
            photoReads.add(entryId to photoId)
            return readPhoto(photoId)
        }

        override suspend fun entryAudio(entryId: String, audioId: String): ByteArray {
            audioReads.add(entryId to audioId)
            return readAudio(audioId)
        }

        override suspend fun deleteEntry(id: String) {
            deletes.add(id)
            beforeDelete()
            val deleted = entries.filter { it.id == id }
            entries = entries.filterNot { it.id == id }
            trash = trash + deleted
        }

        override suspend fun restoreEntry(id: String): LogEntry {
            val deleted = trash.singleOrNull { it.id == id }
                ?: throw FieldlogException.Server(404u, "Not Found", null)
            trash = trash.filterNot { it.id == id }
            val restored = deleted.copy(revision = deleted.revision + 1u)
            entries = entries + restored
            return restored
        }

        override fun close() {
            closed = true
        }
    }

    private companion object {
        const val QUEUE_LIMIT = 16
        val PHOTO = EntryPhoto("0193a4f2-7c1e-7d3a-9b2f-5e8c1a6d4b90", 12u)
        val SECOND_PHOTO = EntryPhoto("0193a4f2-7c1e-7d3a-9b2f-5e8c1a6d4b91", 34u)
        val THIRD_PHOTO = EntryPhoto("0193a4f2-7c1e-7d3a-9b2f-5e8c1a6d4b92", 56u)
        val REMOVE_ALL_PHOTOS = EntryPhotoEdit.Change(emptyList(), emptyList())
        const val MAX_PHOTOS = 4
        const val MAX_TAGS = 3
        const val MAX_TAG_CHARS = 32
        const val MAX_AUDIO_SECONDS = 30
        const val MAX_AUDIO_BYTES = 8
        const val AUDIO_MS_PER_BYTE = 1000u
        val AUDIO = EntryAudio("0193a4f2-7c1e-7d3a-9b2f-5e8c1a6d4ba0", 4u, 4000u)

        /** Stands in for the core's clip check: an empty clip has no duration, and each byte plays for a second. */
        fun inspectAudioForTests(clip: ByteArray): EntryAudioCheck = when {
            clip.isEmpty() -> EntryAudioCheck.InvalidDuration
            clip.size > MAX_AUDIO_BYTES -> EntryAudioCheck.TooLarge
            else -> EntryAudioCheck.Valid(clip.size.toUInt() * AUDIO_MS_PER_BYTE)
        }

        /** Mirrors the core's tag normalization: trimmed, lowercase, and rejected when blank, long, or with a comma. */
        fun normalizedTagForTests(tag: String): String? = tag.trim().lowercase().takeIf {
            it.isNotEmpty() && it.length <= MAX_TAG_CHARS && it.none { char -> char == ',' || char.isISOControl() }
        }

        fun pending(title: String) =
            PendingSave(title, null, EntryDraft(title, null, null), EntryPhotoEdit.Keep, EntryAudioEdit.Keep)

        fun offlineClient() = FakeClient().apply {
            beforeList = { throw FieldlogException.Network("offline") }
            beforeSave = beforeList
        }

        fun entry(id: String) = LogEntry(
            id = id,
            revision = 1uL,
            title = id,
            note = null,
            createdAt = Instant.EPOCH,
            location = null,
            photos = emptyList(),
        )

        fun savedPhoto(jpeg: ByteArray) = EntryPhoto(UUID.randomUUID().toString(), jpeg.size.toUInt())

        /** Asserts that [edit] replaces the clip with [clip], comparing the bytes, which the generated type does not. */
        fun assertReplaces(clip: ByteArray, edit: EntryAudioEdit?) {
            assertArrayEquals(clip, (edit as? EntryAudioEdit.Replace)?.clip)
        }

        fun savedAudio(clip: ByteArray) =
            EntryAudio(UUID.randomUUID().toString(), clip.size.toUInt(), clip.size.toUInt() * AUDIO_MS_PER_BYTE)
    }
}
