package dev.fieldlog.app

import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.EntryAudio
import uniffi.fieldlog_core.EntryAudioCheck
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryFilter
import uniffi.fieldlog_core.EntryLocation
import uniffi.fieldlog_core.EntryPhoto
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.EntryQuery
import uniffi.fieldlog_core.EntrySort
import uniffi.fieldlog_core.ErrorKind
import uniffi.fieldlog_core.ErrorReport
import uniffi.fieldlog_core.FfiConverterTypeLogEntry
import uniffi.fieldlog_core.FieldlogClient
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.LocalDraft
import uniffi.fieldlog_core.LocalNotebook
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.OfflineStore
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.SyncEngine
import uniffi.fieldlog_core.SyncRunStatus
import uniffi.fieldlog_core.SyncTrigger
import uniffi.fieldlog_core.displayTime
import uniffi.fieldlog_core.entryAudioLimits
import uniffi.fieldlog_core.entryPhotoLimits
import uniffi.fieldlog_core.errorKind
import uniffi.fieldlog_core.errorReport
import uniffi.fieldlog_core.formatCoordinates
import uniffi.fieldlog_core.inspectEntryAudio
import uniffi.fieldlog_core.mergeEntries
import uniffi.fieldlog_core.nativeIssuer
import uniffi.fieldlog_core.newEntryId
import uniffi.fieldlog_core.queryEntries
import java.net.InetAddress
import java.net.ServerSocket
import java.nio.file.Files
import java.time.Instant
import java.util.Locale
import java.util.UUID

class BindingsSmokeTest {
    @Test
    fun clientErrorsAreClassifiedByTheCore() {
        assertEquals(ErrorKind.INVALID, errorKind(FieldlogException.Server(422u, "invalid", null)))
        assertEquals(
            ErrorReport("SERVER_ERROR", 500u, "server error 500: failed", "0f6c1a52-aaaa"),
            errorReport(FieldlogException.Server(500u, "failed", "0f6c1a52-aaaa")),
        )
        assertEquals(ErrorKind.MISSING, errorKind(FieldlogException.Server(404u, "missing", null)))
        assertEquals(ErrorKind.REQUEST_REUSED, errorKind(FieldlogException.Server(409u, "reused", null)))
        assertEquals(ErrorKind.STALE_REVISION, errorKind(FieldlogException.Conflict("changed")))
        assertEquals(ErrorKind.RETRYABLE, errorKind(FieldlogException.RetryableServer(503u, "busy", null)))
    }

    @Test
    fun recordingsAreCheckedAndFilteredByTheCore() {
        val limits = entryAudioLimits()
        assertEquals(30u, limits.maxSeconds)
        assertTrue(limits.maxDurationMs > limits.maxSeconds * 1000u)
        assertEquals(EntryAudioCheck.Unsupported, inspectEntryAudio(byteArrayOf(0, 1, 2, 3)))
        assertEquals(EntryAudioCheck.TooLarge, inspectEntryAudio(ByteArray(limits.maxBytes.toInt() + 1)))
        val recorded = LogEntry(
            id = "0193a4f2-7c1e-7d3a-9b2f-5e8c1a6d4ba1",
            title = "Recorded",
            note = null,
            createdAt = Instant.parse("2025-07-24T17:08:00Z"),
            location = null,
            photos = emptyList(),
            audio = EntryAudio("0193a4f2-7c1e-7d3a-9b2f-5e8c1a6d4ba0", 4096u, 4200u),
        )
        val silent = recorded.copy(id = "0193a4f2-7c1e-7d3a-9b2f-5e8c1a6d4ba2", audio = null)
        val query = EntryQuery(text = "", filter = EntryFilter.WITH_AUDIO, sort = EntrySort.NEWEST, tag = null)
        assertEquals(listOf(recorded), queryEntries(listOf(recorded, silent), query, emptyList()))
    }

    @Test
    fun sharedCoordinatesKeepADecimalPointInAFinnishLocale() {
        val previous = Locale.getDefault()
        Locale.setDefault(Locale.forLanguageTag("fi-FI"))
        try {
            assertEquals("60.16990, 24.93841", formatCoordinates(EntryLocation(60.1699, 24.938412)))
        } finally {
            Locale.setDefault(previous)
        }
    }

    @Test
    fun listQueriesAndMergesUseTheCoreOrder() {
        fun note(id: String, title: String, at: String, observedAt: String? = null) = LogEntry(
            id = id,
            title = title,
            note = null,
            createdAt = Instant.parse(at),
            location = null,
            photos = emptyList(),
            observedAt = observedAt?.let(Instant::parse),
        )
        val ten = note("ten", "Site 10", "2026-03-01T00:00:00Z")
        val two = note("two", "Site 2", "2026-03-02T00:00:00Z")
        val imported = note("imported", "Ääni", "2026-03-03T00:00:00Z", observedAt = "2026-02-01T00:00:00Z")
        val entries = listOf(ten, two, imported)

        val byTitle = queryEntries(entries, EntryQuery("", EntryFilter.ALL, EntrySort.TITLE), emptyList())
        assertEquals(listOf("two", "ten", "imported"), byTitle.map { it.id })
        val pending = queryEntries(entries, EntryQuery(" SITE ", EntryFilter.PENDING, EntrySort.NEWEST), listOf("ten"))
        assertEquals(listOf("ten"), pending.map { it.id })
        assertEquals(Instant.parse("2026-02-01T00:00:00Z"), displayTime(imported))
        assertEquals(
            listOf("two", "ten", "imported"),
            mergeEntries(listOf(ten), listOf(imported, two), emptyList()).map { it.id },
        )
    }

    @Test
    fun entryRoundTripsAndAsyncValidationReturnsATypedError() = runBlocking {
        val point = EntryLocation(60.1699, 24.9384)
        for (location in listOf(null, point)) {
            for (photos in listOf(emptyList(), listOf(EntryPhoto("0193a4f2-7c1e-7d3a-9b2f-5e8c1a6d4b90", 12u)))) {
                val entry = LogEntry(
                    id = newEntryId(),
                    title = "Synthetic note",
                    note = null,
                    createdAt = Instant.parse("2026-03-14T12:34:56.123456Z"),
                    location = location,
                    photos = photos,
                )
                assertEquals(entry, FfiConverterTypeLogEntry.lift(FfiConverterTypeLogEntry.lower(entry)))
            }
        }
        val limits = entryPhotoLimits()
        assertTrue(limits.maxBytes > 0u)
        assertTrue(limits.maxDimension > 0u)
        assertTrue(limits.maxPhotos > 0u)
        FieldlogClient("http://127.0.0.1:9").use { client ->
            val result =
                runCatching { client.saveEntryWithMedia(EntryDraft(" ", null, point), newEntryId(), emptyList(), null) }
            assertTrue(result.exceptionOrNull() is FieldlogException.InvalidInput)
        }
    }

    @Test
    fun offlineStoreReopensQueuedSaveOnlyForItsBackend() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "offline-smoke-").toFile()
        val draft = LocalDraft(null, "Synthetic note", "Draft text", false)
        val save =
            PendingSave(
                newEntryId(),
                null,
                EntryDraft(draft.title, draft.note, null),
                EntryPhotoEdit.Keep,
                EntryAudioEdit.Keep,
            )
        try {
            RustOfflineFieldlogStore(OfflineStore(directory.absolutePath, "https://first.example")).use { store ->
                store.saveDraft(draft)
                assertEquals(draft, store.draft(null))
                store.enqueue(save)
            }
            RustOfflineFieldlogStore(OfflineStore(directory.absolutePath, "https://second.example")).use { store ->
                assertTrue(store.pendingSaves().isEmpty())
            }
            RustOfflineFieldlogStore(OfflineStore(directory.absolutePath, "https://first.example")).use { store ->
                assertNull(store.draft(null))
                assertEquals(listOf(save), store.pendingSaves())
            }
        } finally {
            directory.deleteRecursively()
        }
    }

    @Test
    fun nativeAccountBindingsRequireSignInAndIsolateOfflineData() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val services = AndroidAccountServices(context)
        val unconfiguredIssuer = "https://${UUID.randomUUID()}.example"
        assertThrows(AuthException.InvalidProvider::class.java) {
            services.createSession(unconfiguredIssuer)
        }
        val issuer = nativeIssuer()
        if (issuer != null) {
            services.createSession(issuer).use { session ->
                assertThrows(AuthException.NotSignedIn::class.java) { session.accountScope() }
                assertThrows(FieldlogException.Unauthenticated::class.java) {
                    services.createClient("https://backend.example", session, "account-a")
                }
            }
        }

        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "accounts-smoke-").toFile()
        val backend = "https://backend.example"
        val developmentDraft = LocalDraft(null, "Development", "", false)
        val accountDraft = LocalDraft(null, "Account A", "", false)
        try {
            OfflineStore(directory.absolutePath, backend).use { it.saveDraft(developmentDraft) }
            OfflineStore.newForAccount(directory.absolutePath, backend, "account-a").use { it.saveDraft(accountDraft) }
            OfflineStore.newForAccount(directory.absolutePath, backend, "account-b").use { assertNull(it.draft(null)) }
            OfflineStore.newForAccount(directory.absolutePath, backend, "account-a").use {
                assertEquals(accountDraft, it.draft(null))
            }
            OfflineStore(directory.absolutePath, backend).use { assertEquals(developmentDraft, it.draft(null)) }
        } finally {
            directory.deleteRecursively()
        }
    }

    @Test
    fun notebookRequiresConfirmationBeforeQueueingForAnAccount() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "transfer-smoke-").toFile()
        val point = EntryLocation(60.17, 24.94)
        val draft = EntryDraft("Device note", "Private text", point)
        val id = newEntryId()
        try {
            OfflineStore.newForAccount(directory.absolutePath, "https://backend.example", "account-a").use { store ->
                LocalNotebook(directory.absolutePath).use { notebook ->
                    notebook.saveEntryWithMedia(draft, id, emptyList(), null)
                    assertEquals(0u, notebook.moveTo(store))
                    assertTrue(store.pendingSaves().isEmpty())
                }
                LocalNotebook(directory.absolutePath).use { notebook ->
                    val saved = notebook.listEntries().single()
                    assertEquals(id, saved.id)
                    assertEquals(1u, notebook.confirmTransfer(store))
                    assertTrue(notebook.listEntries().isEmpty())
                    assertEquals(0u, notebook.moveTo(store))
                    assertEquals(draft.copy(observedAt = saved.createdAt), store.pendingSaves().single().draft)
                }
            }
        } finally {
            directory.deleteRecursively()
        }
    }

    @Test
    fun pendingNativeCallCanBeCancelled() = runBlocking {
        ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { listener ->
            listener.soTimeout = 5_000
            FieldlogClient("http://127.0.0.1:${listener.localPort}").use { client ->
                val accepted = async(Dispatchers.IO) { listener.accept() }
                val pending = async { client.listEntries() }
                accepted.await().use {
                    withTimeout(2_000) { pending.cancelAndJoin() }
                    assertTrue(pending.isCancelled)
                }
            }
        }
    }

    @Test
    fun syncEngineDrainsQueuedPhotoSaveViaRustCore() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "sync-smoke-").toFile()
        val jpeg = byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 0x01, 0xFF.toByte(), 0xD9.toByte())
        val requestId = newEntryId()
        try {
            LocalNotebook(directory.absolutePath).use { notebook ->
                OfflineStore.newLocal(directory.absolutePath).use { store ->
                    store.enqueue(
                        PendingSave(
                            requestId = requestId,
                            entryId = null,
                            draft = EntryDraft("Synced via Rust", "Sidecar photo", null),
                            photo = EntryPhotoEdit.Change(emptyList(), listOf(jpeg)),
                            audio = EntryAudioEdit.Keep,
                        ),
                    )
                    SyncEngine.newLocal(notebook, store).use { engine ->
                        val outcome = engine.drain(SyncTrigger.MANUAL)
                        assertEquals(SyncRunStatus.COMPLETED, outcome.status)
                        assertNull(outcome.failure)
                        assertTrue(outcome.pending.orEmpty().isEmpty())
                        assertEquals(1, outcome.syncedEntries.size)
                        val synced = outcome.syncedEntries.single()
                        assertTrue(notebook.entryPhoto(synced.id, synced.photos.single().id).contentEquals(jpeg))
                    }
                }
            }
        } finally {
            directory.deleteRecursively()
        }
    }
}
