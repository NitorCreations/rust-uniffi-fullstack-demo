package dev.fieldlog.app

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import uniffi.fieldlog_core.AccountProfile
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.BackgroundSyncResult
import uniffi.fieldlog_core.ConflictResolution
import uniffi.fieldlog_core.ConflictResolutionOutcome
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.EraseState
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.LocalDraft
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.OfflineException
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.SyncOutcome
import uniffi.fieldlog_core.SyncSnapshot
import uniffi.fieldlog_core.SyncTrigger
import java.time.Instant

@OptIn(ExperimentalCoroutinesApi::class)
class BackgroundSyncTest {
    private val dispatcher = StandardTestDispatcher()

    @Before
    fun setUp() {
        Dispatchers.setMain(dispatcher)
    }

    @After
    fun tearDown() {
        Dispatchers.resetMain()
    }

    @Test
    fun workerRefusesToOpenStoreWhenErasureIsPending() = runTest {
        val services = StubAccountServices(erasurePending = true)
        val runner = BackgroundSyncRunner(
            preferences = StubPreferences(authIssuer = "https://id.example", backendOverride = "https://api.example"),
            deployment = AppDeployment.Release("https://api.example", "https://id.example"),
            accountServices = services,
            createAnonymousClient = { error("unexpected anonymous client") },
            createAnonymousStore = { error("unexpected anonymous store") },
            createSyncEngine = { _, _ -> error("unexpected sync engine") },
        )

        assertEquals(BackgroundSyncResult.Done, runner.run())
        assertEquals(0, services.sessionCreations)
        assertEquals(0, services.storeCreations)
    }

    @Test
    fun workerRevalidatesAccountAndDrainsPendingOnColdStart() = runTest {
        val store = StubOfflineStore(listOf(PendingSaveSummary("req-1", null, "Queued note")))
        val services = StubAccountServices(store = store)
        var backgroundPasses = 0
        var closed = false
        val runner = BackgroundSyncRunner(
            preferences = StubPreferences(authIssuer = "https://id.example", backendOverride = "https://api.example"),
            deployment = AppDeployment.Release("https://api.example", "https://id.example"),
            accountServices = services,
            createAnonymousClient = { error("unexpected") },
            createAnonymousStore = { error("unexpected") },
            createSyncEngine = { _, _ ->
                object : FieldlogSyncEngine {
                    override suspend fun drain(trigger: SyncTrigger): SyncOutcome = error("unused")
                    override suspend fun backgroundPass(): BackgroundSyncResult {
                        backgroundPasses += 1
                        return BackgroundSyncResult.Done
                    }
                    override fun resolveConflict(
                        requestId: String,
                        resolution: ConflictResolution,
                        serverEntry: LogEntry?,
                        reviewedRevision: ULong?,
                    ): ConflictResolutionOutcome = error("unused")
                    override fun discardFirstPending(requestId: String): SyncSnapshot = error("unused")
                    override fun resetBackoff() = Unit
                    override fun close() {
                        closed = true
                    }
                }
            },
        )

        assertEquals(BackgroundSyncResult.Done, runner.run())
        assertEquals(1, backgroundPasses)
        assertEquals(1, services.sessionCreations)
        assertEquals(1, services.storeCreations)
        assertTrue(closed)
    }

    @Test
    fun workerReturnsTheCoreBackgroundDecision() = runTest {
        val store = StubOfflineStore(listOf(PendingSaveSummary("req-1", null, "Queued note")))
        val services = StubAccountServices(store = store)
        val retry = BackgroundSyncResult.RetryLater(30uL)
        val runner = BackgroundSyncRunner(
            preferences = StubPreferences(authIssuer = "https://id.example", backendOverride = "https://api.example"),
            deployment = AppDeployment.Release("https://api.example", "https://id.example"),
            accountServices = services,
            createAnonymousClient = { error("unexpected") },
            createAnonymousStore = { error("unexpected") },
            createSyncEngine = { _, _ -> stubEngine(retry) },
        )
        assertEquals(retry, runner.run())
    }

    @Test
    fun workerRetriesWhenSecureOrOfflineStorageIsBrieflyUnavailable() = runTest {
        val runner = { services: StubAccountServices ->
            BackgroundSyncRunner(
                preferences = StubPreferences(
                    authIssuer = "https://id.example",
                    backendOverride = "https://api.example",
                ),
                deployment = AppDeployment.Release("https://api.example", "https://id.example"),
                accountServices = services,
                createAnonymousClient = { error("unexpected") },
                createAnonymousStore = { error("unexpected") },
                createSyncEngine = { _, _ -> error("unexpected") },
            )
        }
        for (services in listOf(
            StubAccountServices(sessionFailure = IllegalStateException("keystore locked")),
            StubAccountServices(scopeFailure = AuthException.Platform()),
            StubAccountServices(storeFailure = OfflineException.Storage()),
        )) {
            assertTrue(runner(services).run() is BackgroundSyncResult.RetryLater)
        }
        // A store that rejects its configuration never opens, so the job ends.
        val rejected = StubAccountServices(storeFailure = OfflineException.InvalidInput())
        assertEquals(BackgroundSyncResult.Done, runner(rejected).run())
    }

    @Test
    fun workerSkipsWhenSignedOutOrLocalOnly() = runTest {
        val services = StubAccountServices(signedIn = false)
        val signedOutRunner = BackgroundSyncRunner(
            preferences = StubPreferences(authIssuer = "https://id.example", backendOverride = "https://api.example"),
            deployment = AppDeployment.Release("https://api.example", "https://id.example"),
            accountServices = services,
            createAnonymousClient = { error("unexpected") },
            createAnonymousStore = { error("unexpected") },
            createSyncEngine = { _, _ -> error("unexpected") },
        )
        assertEquals(BackgroundSyncResult.Done, signedOutRunner.run())
        assertEquals(0, services.storeCreations)

        val localRunner = BackgroundSyncRunner(
            preferences = StubPreferences(localOnly = true, authIssuer = "https://id.example"),
            deployment = AppDeployment.Release("https://api.example", "https://id.example"),
            accountServices = services,
            createAnonymousClient = { error("unexpected") },
            createAnonymousStore = { error("unexpected") },
            createSyncEngine = { _, _ -> error("unexpected") },
        )
        assertEquals(BackgroundSyncResult.Done, localRunner.run())
        assertEquals(0, services.storeCreations)
    }

    @Test
    fun connectivityRestoredRetriesImmediatelyAndCancelsBackgroundScheduleOnSuccess() = runTest {
        val scheduler = RecordingSyncScheduler()
        var failNetwork = true
        val store = InMemoryOfflineStore().apply {
            enqueue(
                PendingSave(
                    "req-1",
                    null,
                    EntryDraft("Reconnect note", null, null),
                    EntryPhotoEdit.Keep,
                    EntryAudioEdit.Keep,
                ),
            )
        }
        val client = object : EntryClient {
            var saves = 0
            override suspend fun listEntries(): List<LogEntry> = emptyList()
            override suspend fun saveEntryWithMedia(
                draft: EntryDraft,
                requestId: String,
                jpegs: List<ByteArray>,
                audio: ByteArray?,
            ): LogEntry {
                saves += 1
                if (failNetwork) throw FieldlogException.Network("offline")
                return LogEntry(
                    id = requestId,
                    revision = 1uL,
                    title = draft.title,
                    note = draft.note,
                    createdAt = Instant.EPOCH,
                    location = draft.location,
                    photos = emptyList(),
                )
            }
            override suspend fun updateEntryWithMedia(
                id: String,
                draft: EntryDraft,
                photo: EntryPhotoEdit,
                audio: EntryAudioEdit,
                baseRevision: ULong?,
            ): LogEntry = error("unused")
            override suspend fun entryPhoto(entryId: String, photoId: String): ByteArray = error("unused")
            override suspend fun entryAudio(entryId: String, audioId: String): ByteArray = error("unused")
            override suspend fun deleteEntry(id: String) = Unit
            override fun close() = Unit
        }
        val model = FieldlogViewModel(
            SavedStateHandle(),
            StubPreferences(developmentMode = true),
            createClient = { client },
            locationProvider = CurrentLocationProvider { EditorLocation.Unavailable },
            validate = { emptyList() },
            newId = { "req-next" },
            createOfflineStore = { store },
            storageDispatcher = dispatcher,
            createSyncEngine = { c, s -> FakeSyncEngine(c, s, { emptyList() }, { "req-next" }) },
            syncScheduler = scheduler,
            merge = ::mergeEntriesForTests,
            classify = ::errorKindForTests,
            describe = ::errorReportForTests,
        )
        model.setForeground(true)
        runCurrent()
        assertEquals(1, client.saves)
        assertEquals(R.string.offline_sync_network, model.state.value.syncError)
        assertTrue(scheduler.scheduledDelays.isNotEmpty())

        failNetwork = false
        model.onConnectivityRestored()
        runCurrent()
        assertEquals(2, client.saves)
        assertTrue(model.state.value.pending.isEmpty())
        assertFalse(model.state.value.isSyncing)
        assertTrue(scheduler.cancelCount >= 1)
    }

    private fun stubEngine(result: BackgroundSyncResult): FieldlogSyncEngine = object : FieldlogSyncEngine {
        override suspend fun drain(trigger: SyncTrigger): SyncOutcome = error("unused")
        override suspend fun backgroundPass(): BackgroundSyncResult = result
        override fun resolveConflict(
            requestId: String,
            resolution: ConflictResolution,
            serverEntry: LogEntry?,
            reviewedRevision: ULong?,
        ): ConflictResolutionOutcome = error("unused")
        override fun discardFirstPending(requestId: String): SyncSnapshot = error("unused")
        override fun resetBackoff() = Unit
    }
}

private class RecordingSyncScheduler : SyncScheduler {
    val scheduledDelays = mutableListOf<Long>()
    var cancelCount = 0

    override fun schedule(delaySeconds: Long) {
        scheduledDelays.add(delaySeconds)
    }

    override fun cancel() {
        cancelCount += 1
    }
}

private class StubPreferences(
    override var backendOverride: String = "",
    override var attachLocationByDefault: Boolean = false,
    override var authIssuer: String = "",
    override var authSignInRequired: Boolean = false,
    override var localOnly: Boolean = false,
    override var developmentMode: Boolean = false,
    override var expiredAccountScope: String = "",
) : FieldlogPreferences {
    override fun save(backendOverride: String, attachLocationByDefault: Boolean) {
        this.backendOverride = backendOverride
        this.attachLocationByDefault = attachLocationByDefault
    }

    override fun saveAccount(issuer: String, signInRequired: Boolean): Boolean {
        authIssuer = issuer
        authSignInRequired = signInRequired
        return true
    }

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
}

private class StubAccountServices(
    private val erasurePending: Boolean = false,
    private val signedIn: Boolean = true,
    private val store: OfflineFieldlogStore = StubOfflineStore(emptyList()),
    private val sessionFailure: Exception? = null,
    private val scopeFailure: Exception? = null,
    private val storeFailure: Exception? = null,
) : AccountServices {
    var sessionCreations = 0
    var storeCreations = 0

    override fun createSession(issuer: String): AccountSession {
        sessionCreations += 1
        sessionFailure?.let { throw it }
        return object : AccountSession {
            override fun accountScope(): String {
                scopeFailure?.let { throw it }
                return if (signedIn) "scope-a" else throw AuthException.NotSignedIn()
            }
            override fun accountProfile(): AccountProfile = AccountProfile("User", "user@example.test")
            override fun accountManagementUrl(): String? = "https://id.example/account"
            override suspend fun signIn(intent: SignInIntent) = Unit
            override suspend fun signOut() = Unit
            override fun close() = Unit
        }
    }

    override fun erasurePending(): Boolean = erasurePending

    override suspend fun resumeErasure(issuer: String, url: String, confirmResend: Boolean): EraseState =
        EraseState.NONE

    override fun createClient(url: String, session: AccountSession, scope: String): EntryClient = object : EntryClient {
        override suspend fun listEntries(): List<LogEntry> = emptyList()
        override suspend fun saveEntryWithMedia(
            draft: EntryDraft,
            requestId: String,
            jpegs: List<ByteArray>,
            audio: ByteArray?,
        ): LogEntry = error("unused")
        override suspend fun updateEntryWithMedia(
            id: String,
            draft: EntryDraft,
            photo: EntryPhotoEdit,
            audio: EntryAudioEdit,
            baseRevision: ULong?,
        ): LogEntry = error("unused")
        override suspend fun entryPhoto(entryId: String, photoId: String): ByteArray = error("unused")
        override suspend fun entryAudio(entryId: String, audioId: String): ByteArray = error("unused")
        override suspend fun deleteEntry(id: String) = Unit
        override fun close() = Unit
    }

    override fun createStore(url: String, scope: String): OfflineFieldlogStore {
        storeCreations += 1
        storeFailure?.let { throw it }
        return store
    }
}

private class StubOfflineStore(private val items: List<PendingSaveSummary>) : OfflineFieldlogStore {
    override fun draft(entryId: String?): LocalDraft? = null
    override fun saveDraft(draft: LocalDraft) = Unit
    override fun removeDraft(entryId: String?) = Unit
    override fun enqueue(save: PendingSave) = Unit
    override fun enqueueDelete(entryId: String, baseRevision: ULong?) = Unit
    override fun replacePending(requestId: String, save: PendingSave) = Unit
    override fun pendingSaves(): List<PendingSave> = emptyList()
    override fun pendingMetadata(): List<PendingSaveSummary> = items
    override fun removePending(requestId: String) = Unit
    override fun cachedEntries(): List<LogEntry> = emptyList()
    override fun cacheEntries(entries: List<LogEntry>) = Unit
    override fun mergeCachedEntries(saved: List<LogEntry>, removedIds: List<String>) = Unit
}

private class InMemoryOfflineStore : OfflineFieldlogStore {
    private val pending = mutableListOf<PendingSave>()
    private var entries = emptyList<LogEntry>()
    override fun draft(entryId: String?): LocalDraft? = null
    override fun saveDraft(draft: LocalDraft) = Unit
    override fun removeDraft(entryId: String?) = Unit
    override fun enqueue(save: PendingSave) {
        pending.add(save)
    }
    override fun enqueueDelete(entryId: String, baseRevision: ULong?) = Unit
    override fun replacePending(requestId: String, save: PendingSave) {
        val index = pending.indexOfFirst { it.requestId == requestId }
        pending[index] = save
    }
    override fun pendingSaves(): List<PendingSave> = pending.toList()
    override fun removePending(requestId: String) {
        pending.removeAll { it.requestId == requestId }
    }
    override fun cachedEntries(): List<LogEntry> = entries
    override fun cacheEntries(entries: List<LogEntry>) {
        this.entries = entries
    }
    override fun mergeCachedEntries(saved: List<LogEntry>, removedIds: List<String>) {
        entries = mergeEntriesForTests(entries, saved, removedIds)
    }
}
