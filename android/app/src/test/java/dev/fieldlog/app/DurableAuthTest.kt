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
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import uniffi.fieldlog_core.AccountProfile
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.EntryAudioEdit
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryPhotoEdit
import uniffi.fieldlog_core.EraseState
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.PendingSave
import uniffi.fieldlog_core.SignInIntent

@OptIn(ExperimentalCoroutinesApi::class)
class DurableAuthTest {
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
    fun releaseRedirectValidationAllowsOnlyExactVerifiedHttpsCallback() {
        val host = "fieldlog.example"
        assertTrue(
            isAllowedRedirectCallbackUrl("https://fieldlog.example/auth/callback/android?code=1&state=2", false, host),
        )
        assertFalse(
            isAllowedRedirectCallbackUrl("dev.fieldlog.android-release:/oauth2redirect?code=1&state=2", false, host),
        )
        assertFalse(
            isAllowedRedirectCallbackUrl("dev.fieldlog.android-debug:/oauth2redirect?code=1&state=2", false, host),
        )
        assertFalse(
            isAllowedRedirectCallbackUrl("https://evil.example/auth/callback/android?code=1&state=2", false, host),
        )
        assertFalse(
            isAllowedRedirectCallbackUrl("https://fieldlog.example/auth/callback/ios?code=1&state=2", false, host),
        )
        assertFalse(
            isAllowedRedirectCallbackUrl("http://fieldlog.example/auth/callback/android?code=1&state=2", false, host),
        )
        assertFalse(
            isAllowedRedirectCallbackUrl(
                "https://fieldlog.example:8443/auth/callback/android?code=1&state=2",
                false,
                host,
            ),
        )
        assertFalse(
            isAllowedRedirectCallbackUrl(
                "https://fieldlog.example/auth/callback/android?code=1&state=2#frag",
                false,
                host,
            ),
        )

        // Debug builds still allow explicit debug/test custom schemes.
        assertTrue(
            isAllowedRedirectCallbackUrl("dev.fieldlog.android-debug:/oauth2redirect?code=1&state=2", true, host),
        )
        assertTrue(isAllowedRedirectCallbackUrl("dev.fieldlog.android-test:/oauth2redirect?code=1&state=2", true, host))
    }

    @Test
    fun durableSignInSurvivesProcessDeathAndRejectsDuplicateCallback() = runTest {
        val prefs = DurableTestPreferences(
            authIssuer = "https://id.example",
            backendOverride = "https://api.example",
        )
        val durableBackend = DurableTestAccountServices()
        val firstProcess = FieldlogViewModel(
            SavedStateHandle(),
            prefs,
            createClient = { error("unused") },
            locationProvider = CurrentLocationProvider { EditorLocation.Unavailable },
            storageDispatcher = dispatcher,
            accountServices = durableBackend,
            deployment = AppDeployment.Release("https://api.example", "https://id.example"),
            merge = ::mergeEntriesForTests,
            classify = ::errorKindForTests,
            describe = ::errorReportForTests,
        )
        runCurrent()

        firstProcess.signIn(SignInIntent.SIGN_IN)
        runCurrent()
        assertEquals("https://id.example", prefs.pendingSignInIssuer)
        assertEquals(1, durableBackend.launchedUrls.size)
        assertTrue(firstProcess.state.value.isAccountBusy)

        // Simulate OS process death: discard the first ViewModel completely and create a fresh cold-start ViewModel.
        val restartedProcess = FieldlogViewModel(
            SavedStateHandle(),
            prefs,
            createClient = { error("unused") },
            locationProvider = CurrentLocationProvider { EditorLocation.Unavailable },
            storageDispatcher = dispatcher,
            accountServices = durableBackend,
            deployment = AppDeployment.Release("https://api.example", "https://id.example"),
            merge = ::mergeEntriesForTests,
            classify = ::errorKindForTests,
            describe = ::errorReportForTests,
        )
        runCurrent()
        assertFalse(restartedProcess.state.value.isSignedIn)

        restartedProcess.completePendingSignIn("https://fieldlog.example/auth/callback/android?code=ok&state=s1")
        runCurrent()
        assertTrue(restartedProcess.state.value.isSignedIn)
        assertEquals("scope-1", restartedProcess.state.value.accountScope)
        assertEquals("", prefs.pendingSignInIssuer)
        assertNull(restartedProcess.state.value.accountError)

        // Replaying the same callback must be ignored/rejected without clearing or re-running sign-in.
        restartedProcess.completePendingSignIn("https://fieldlog.example/auth/callback/android?code=ok&state=s1")
        runCurrent()
        assertTrue(restartedProcess.state.value.isSignedIn)
        assertEquals(1, durableBackend.completedCallbacks.size)
    }

    @Test
    fun closingBrowserCancelsPendingDurableSignInWithoutError() = runTest {
        val prefs = DurableTestPreferences(
            authIssuer = "https://id.example",
            backendOverride = "https://api.example",
        )
        val durableBackend = DurableTestAccountServices()
        val model = FieldlogViewModel(
            SavedStateHandle(),
            prefs,
            createClient = { error("unused") },
            locationProvider = CurrentLocationProvider { EditorLocation.Unavailable },
            storageDispatcher = dispatcher,
            accountServices = durableBackend,
            deployment = AppDeployment.Release("https://api.example", "https://id.example"),
            merge = ::mergeEntriesForTests,
            classify = ::errorKindForTests,
            describe = ::errorReportForTests,
        )
        runCurrent()

        model.signIn(SignInIntent.SIGN_IN)
        runCurrent()
        assertTrue(model.state.value.isAccountBusy)

        model.cancelPendingSignIn()
        runCurrent()
        assertFalse(model.state.value.isAccountBusy)
        assertFalse(model.state.value.isSignedIn)
        assertEquals("", prefs.pendingSignInIssuer)
        assertNull(model.state.value.accountError)
        assertEquals(1, durableBackend.cancelCount)
    }
}

private class DurableTestPreferences(
    override var backendOverride: String = "",
    override var attachLocationByDefault: Boolean = false,
    override var authIssuer: String = "",
    override var authSignInRequired: Boolean = false,
    override var localOnly: Boolean = false,
    override var developmentMode: Boolean = false,
    override var expiredAccountScope: String = "",
    override var pendingSignInIssuer: String = "",
) : FieldlogPreferences {
    override fun savePendingSignInIssuer(issuer: String): Boolean {
        pendingSignInIssuer = issuer
        return true
    }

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

private class DurableTestAccountServices : AccountServices {
    override val usesDurableSignIn: Boolean = true
    val launchedUrls = mutableListOf<String>()
    val completedCallbacks = mutableListOf<String>()
    var cancelCount = 0
    private var pendingState: String? = null
    private var signedInScope: String? = null

    override fun launchBrowserSignIn(authorizationUrl: String) {
        launchedUrls.add(authorizationUrl)
    }

    override fun createSession(issuer: String): AccountSession = object : AccountSession {
        override fun accountScope(): String = signedInScope ?: throw AuthException.NotSignedIn()
        override fun accountProfile(): AccountProfile = AccountProfile("User", "user@example.test")
        override fun accountManagementUrl(): String? = "$issuer/account"
        override suspend fun signIn(intent: SignInIntent) = error("durable flow expected")
        override suspend fun beginSignIn(intent: SignInIntent): String {
            pendingState = "s1"
            return "$issuer/authorize?state=s1"
        }

        override suspend fun completeSignIn(callbackUrl: String) {
            val expected = pendingState
            pendingState = null
            if (expected == null || !callbackUrl.contains("state=$expected")) {
                throw AuthException.InvalidCallback()
            }
            completedCallbacks.add(callbackUrl)
            signedInScope = "scope-1"
        }

        override fun cancelPendingSignIn() {
            pendingState = null
            cancelCount += 1
        }

        override suspend fun signOut() {
            signedInScope = null
        }

        override fun close() = Unit
    }

    override fun erasurePending(): Boolean = false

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

    override fun createStore(url: String, scope: String): OfflineFieldlogStore = object : OfflineFieldlogStore {
        override fun draft(entryId: String?) = null
        override fun saveDraft(draft: uniffi.fieldlog_core.LocalDraft) = Unit
        override fun removeDraft(entryId: String?) = Unit
        override fun enqueue(save: PendingSave) = Unit
        override fun enqueueDelete(entryId: String, baseRevision: ULong?) = Unit
        override fun replacePending(requestId: String, save: PendingSave) = Unit
        override fun pendingSaves(): List<PendingSave> = emptyList()
        override fun removePending(requestId: String) = Unit
        override fun cachedEntries(): List<LogEntry> = emptyList()
        override fun cacheEntries(entries: List<LogEntry>) = Unit
        override fun mergeCachedEntries(saved: List<LogEntry>, removedIds: List<String>) = Unit
    }
}
