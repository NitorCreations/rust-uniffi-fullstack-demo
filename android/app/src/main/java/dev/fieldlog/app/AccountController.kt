package dev.fieldlog.app

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.EraseException
import uniffi.fieldlog_core.EraseState
import uniffi.fieldlog_core.FieldlogException
import uniffi.fieldlog_core.SignInIntent
import java.net.URI
import java.net.URISyntaxException

/** Owns account lifecycle, erasure recovery, session locking, and explicit local-note transfer. */
internal class AccountController(
    private val host: FieldlogSessionHost,
    private val preferences: FieldlogPreferences,
    private val accountServices: AccountServices?,
    private val deployment: AppDeployment,
    private val localNotes: LocalNotes?,
) {
    private data class TransferBatch(
        val moved: Result<Int>,
        val hasDeviceNotes: Result<Boolean>,
        val pending: Result<List<PendingSaveSummary>>,
    )

    var signInRequired: Boolean = preferences.authSignInRequired &&
        (deployment !is AppDeployment.Release || preferences.authIssuer == deployment.issuer)
        private set

    private var lockCleanupSession: AccountSession? = null
    private var transferJob: Job? = null

    fun onConnectionRetired() {
        transferJob = null
    }

    /** Checks the durable obligation before opening the account store, even for an expired session. */
    fun checkAccountErasure() = recoverAccountErasure(confirmResend = false)

    /** A separate user confirmation permits another same-account browser authorization, never automatic replay. */
    fun confirmErasureRetry() {
        if (host.mutableState.value.erasure == EraseState.UNCONFIRMED) recoverAccountErasure(confirmResend = true)
    }

    fun finishErasure() {
        if (host.mutableState.value.erasure != EraseState.COMPLETE) return
        if (!saveAccountPreferences(host.mutableState.value.authIssuer, signInRequired = true) ||
            !preferences.saveExpiredAccountScope("") || !preferences.saveLocalOnly(false)
        ) {
            host.mutableState.update { it.copy(accountError = R.string.auth_state_save_failed) }
            return
        }
        host.mutableState.update { it.copy(erasure = null, accountError = null) }
    }

    /** Only offer interactive sign-in when both HTTPS endpoints are configured. */
    fun canSignIn(
        issuer: String = host.mutableState.value.authIssuer,
        backend: String = host.mutableState.value.backendOverride,
    ): Boolean = isSecureUrl(issuer.trim()) && isSecureUrl(host.resolvedUrl(backend.trim()))

    /**
     * Signs in through the system browser.
     * Signing in does not authorize moving device notes.
     * Cancelling returns to the previous mode without an error.
     */
    fun signIn(issuer: String, intent: SignInIntent = SignInIntent.SIGN_IN) {
        val trimmed = issuer.trim()
        val current = host.mutableState.value
        val error = when {
            current.isAccountBusy || accountChangeBlocked() -> R.string.auth_busy
            current.isSignedIn -> R.string.auth_sign_in_required
            deployment == AppDeployment.InvalidRelease -> R.string.release_configuration_invalid
            trimmed.isEmpty() -> R.string.auth_issuer_required
            deployment is AppDeployment.Release && trimmed != deployment.issuer -> R.string.release_issuer_fixed
            !isSecureUrl(trimmed) -> R.string.auth_invalid_issuer
            !isSecureUrl(host.resolvedUrl(current.backendOverride)) -> R.string.auth_https_required
            else -> null
        }
        if (error != null) {
            host.mutableState.update { it.copy(accountError = error) }
            return
        }
        val services = accountServices
        if (services == null) {
            host.mutableState.update { it.copy(accountError = R.string.auth_unavailable) }
            return
        }
        val candidate = try {
            services.createSession(trimmed)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            host.mutableState.update { it.copy(accountError = e.accountErrorResource()) }
            return
        }
        host.mutableState.update { it.copy(isAccountBusy = true, accountError = null) }
        host.stopForAccount(R.string.auth_sign_in_required)
        if (services.usesDurableSignIn) {
            beginDurableSignIn(services, candidate, trimmed, intent)
            return
        }
        host.viewModelScope.launch {
            var candidateClosed = false
            try {
                candidate.signIn(intent)
                candidateClosed = finishSignInSession(candidate, trimmed)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val restoreError = restoreConnection()
                host.mutableState.update {
                    it.copy(
                        accountError = if (restoreError == R.string.auth_state_save_failed) {
                            restoreError
                        } else {
                            e.accountErrorOrNull()
                        },
                    )
                }
            } finally {
                if (!candidateClosed && host.authSession !== candidate && lockCleanupSession !== candidate) {
                    candidate.close()
                }
                host.mutableState.update { it.copy(isAccountBusy = lockCleanupSession != null) }
            }
        }
    }

    /** Completes a durable browser sign-in callback, including on cold start after process death. */
    fun completePendingSignIn(callbackUrl: String) {
        val current = host.mutableState.value
        val services = accountServices ?: return
        if (current.erasure != null || current.checkingErasure) return
        val pendingIssuer = preferences.pendingSignInIssuer.trim()
        preferences.savePendingSignInIssuer("")
        if (pendingIssuer.isEmpty()) return
        if (deployment == AppDeployment.InvalidRelease) return
        if (deployment is AppDeployment.Release && pendingIssuer != deployment.issuer) return

        val candidate = try {
            services.createSession(pendingIssuer)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            restoreConnection()
            host.mutableState.update { it.copy(isAccountBusy = false, accountError = e.accountErrorResource()) }
            return
        }
        host.mutableState.update { it.copy(isAccountBusy = true, accountError = null) }
        host.stopForAccount(R.string.auth_sign_in_required)
        host.viewModelScope.launch {
            var candidateClosed = false
            try {
                candidate.completeSignIn(callbackUrl)
                candidateClosed = finishSignInSession(candidate, pendingIssuer)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val restoreError = restoreConnection()
                host.mutableState.update {
                    it.copy(
                        accountError = if (restoreError == R.string.auth_state_save_failed) {
                            restoreError
                        } else {
                            e.accountErrorOrNull()
                        },
                    )
                }
            } finally {
                if (!candidateClosed && host.authSession !== candidate && lockCleanupSession !== candidate) {
                    candidate.close()
                }
                host.mutableState.update { it.copy(isAccountBusy = lockCleanupSession != null) }
            }
        }
    }

    /** Cancels an in-flight durable browser sign-in when the user closes the Custom Tab. */
    fun cancelPendingSignIn(launchFailed: Boolean = false) {
        val pendingIssuer = preferences.pendingSignInIssuer.trim()
        if (pendingIssuer.isEmpty()) return
        preferences.savePendingSignInIssuer("")
        accountServices?.let { services ->
            runCatching {
                services.createSession(pendingIssuer).use { it.cancelPendingSignIn() }
            }
        }
        val restoreError = restoreConnection()
        host.mutableState.update {
            it.copy(
                isAccountBusy = lockCleanupSession != null,
                accountError = when {
                    restoreError == R.string.auth_state_save_failed -> restoreError
                    launchFailed -> R.string.auth_unavailable
                    else -> null
                },
            )
        }
    }

    private fun beginDurableSignIn(
        services: AccountServices,
        candidate: AccountSession,
        issuer: String,
        intent: SignInIntent,
    ) {
        host.viewModelScope.launch {
            try {
                val authorizationUrl = candidate.beginSignIn(intent)
                if (!preferences.savePendingSignInIssuer(issuer)) {
                    runCatching { candidate.cancelPendingSignIn() }
                    restoreConnection()
                    host.mutableState.update {
                        it.copy(isAccountBusy = false, accountError = R.string.auth_state_save_failed)
                    }
                    return@launch
                }
                services.launchBrowserSignIn(authorizationUrl)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                preferences.savePendingSignInIssuer("")
                runCatching { candidate.cancelPendingSignIn() }
                val restoreError = restoreConnection()
                host.mutableState.update {
                    it.copy(
                        isAccountBusy = lockCleanupSession != null,
                        accountError = if (restoreError == R.string.auth_state_save_failed) {
                            restoreError
                        } else {
                            e.accountErrorOrNull()
                        },
                    )
                }
            } finally {
                candidate.close()
            }
        }
    }

    private suspend fun finishSignInSession(candidate: AccountSession, issuer: String): Boolean {
        val scope = try {
            candidate.accountScope()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            val cleared = cancellableResult { candidate.signOut() }.isSuccess
            val restoreError = restoreConnection()
            host.mutableState.update {
                it.copy(
                    accountError = when {
                        !cleared -> R.string.auth_lock_failed
                        restoreError == R.string.auth_state_save_failed -> restoreError
                        else -> e.accountErrorOrNull()
                    },
                )
            }
            return false
        }
        if (!saveAccountPreferences(issuer, signInRequired = false)) {
            val cleared = cancellableResult { candidate.signOut() }.isSuccess
            restoreConnection()
            host.mutableState.update {
                it.copy(
                    accountError = if (cleared) R.string.auth_state_save_failed else R.string.auth_lock_failed,
                )
            }
            return false
        }
        preferences.saveLocalOnly(false)
        preferences.saveExpiredAccountScope("")
        host.mutableState.update { it.copy(authIssuer = issuer, accountScope = scope, isSignedIn = true) }
        host.authSession = candidate
        val connectionError = host.connect(host.resolvedUrl(host.mutableState.value.backendOverride))
        if (connectionError == R.string.auth_sign_in_required) {
            val saved = lockAccount(candidate)
            if (saved) host.mutableState.update { it.copy(accountError = connectionError) }
            return true
        } else if (connectionError != null) {
            host.mutableState.update { it.copy(refreshError = connectionError, accountError = connectionError) }
        } else {
            host.startConnectionWork()
        }
        return false
    }

    /** Signs out and returns to the welcome screen. Account notes stay in that account's offline store. */
    fun signOut() {
        val current = host.mutableState.value
        val active = host.authSession
        if (current.isAccountBusy || accountChangeBlocked()) {
            host.mutableState.update { it.copy(accountError = R.string.auth_busy) }
            return
        }
        if (current.accountMode == AccountMode.SessionExpired) {
            forgetSignIn()
            host.stopForAccount(R.string.auth_sign_in_required)
            enterSignedOut()
            return
        }
        if (active == null || !current.isSignedIn) {
            host.mutableState.update { it.copy(accountError = R.string.auth_sign_in_required) }
            return
        }
        host.mutableState.update { it.copy(isAccountBusy = true, accountError = null) }
        val store = host.offlineStore
        host.stopForAccount(R.string.auth_sign_in_required, keepSession = active, keepStore = store)
        host.viewModelScope.launch {
            try {
                active.signOut()
                releaseTransfer(store)
                if (!saveAccountPreferences(current.authIssuer, signInRequired = true)) {
                    host.mutableState.update { it.copy(accountError = R.string.auth_state_save_failed) }
                }
                forgetSignIn()
                enterSignedOut()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                host.authSession = active
                val restoreError = restoreConnection()
                host.mutableState.update {
                    it.copy(
                        accountError = if (restoreError == R.string.auth_state_save_failed) {
                            restoreError
                        } else {
                            e.accountErrorResource()
                        },
                    )
                }
            } finally {
                if (host.offlineStore !== store) store?.close()
                if (host.authSession !== active && lockCleanupSession !== active) active.close()
                host.mutableState.update { it.copy(isAccountBusy = lockCleanupSession != null) }
            }
        }
    }

    fun useDevelopmentMode() {
        val current = host.mutableState.value
        if (deployment != AppDeployment.Development) {
            host.mutableState.update { it.copy(accountError = R.string.auth_sign_in_required) }
            return
        }
        if (current.isAccountBusy || accountChangeBlocked()) {
            host.mutableState.update { it.copy(accountError = R.string.auth_busy) }
            return
        }
        if (current.isSignedIn) return
        if (current.authIssuer.isEmpty()) {
            if (current.accountMode == AccountMode.Anonymous) return
            if (!preferences.saveDevelopmentMode(true)) {
                host.mutableState.update { it.copy(accountError = R.string.auth_state_save_failed) }
                return
            }
            host.mutableState.update { it.copy(accountError = null) }
            host.stopForAccount(R.string.auth_sign_in_required)
            restoreConnection()?.let { error -> host.mutableState.update { it.copy(accountError = error) } }
            return
        }
        val services = accountServices
        if (services == null) {
            host.mutableState.update { it.copy(accountError = R.string.auth_unavailable) }
            return
        }
        val active = try {
            services.createSession(current.authIssuer)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            host.mutableState.update { it.copy(accountError = e.accountErrorResource()) }
            return
        }
        host.mutableState.update { it.copy(isAccountBusy = true, accountError = null) }
        host.stopForAccount(R.string.auth_sign_in_required)
        host.viewModelScope.launch {
            try {
                active.signOut()
                if (!saveAccountPreferences("", signInRequired = false) || !preferences.saveDevelopmentMode(true)) {
                    host.mutableState.update { it.copy(accountError = R.string.auth_state_save_failed) }
                    return@launch
                }
                forgetSignIn()
                host.mutableState.update { it.copy(authIssuer = "") }
                val error = restoreConnection()
                if (error != null) host.mutableState.update { it.copy(accountError = error) }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                host.mutableState.update { it.copy(accountError = e.accountErrorResource()) }
            } finally {
                active.close()
                host.mutableState.update { it.copy(isAccountBusy = false) }
            }
        }
    }

    /** Remembers the choice to use the app without an account and opens the local notebook. */
    fun continueWithoutAccount() {
        val current = host.mutableState.value
        if (current.isAccountBusy || current.erasure != null || current.accountMode != AccountMode.Welcome) return
        if (localNotes == null) {
            host.mutableState.update { it.copy(accountError = R.string.local_notes_unavailable) }
            return
        }
        if (!preferences.saveLocalOnly(true)) {
            host.mutableState.update { it.copy(accountError = R.string.auth_state_save_failed) }
            return
        }
        host.mutableState.update { it.copy(accountError = null) }
        enterSignedOut()
    }

    /** Stops and drains replay before opening the system browser. Only a pre-request refusal can restore the account. */
    fun deleteAccount() {
        val current = host.mutableState.value
        val active = host.authSession
        val activeClient = host.client as? AccountClient
        if (current.isAccountBusy || accountChangeBlocked()) {
            host.mutableState.update { it.copy(accountError = R.string.auth_busy) }
            return
        }
        if (active == null || activeClient == null || current.accountMode != AccountMode.SignedIn) {
            host.mutableState.update { it.copy(accountError = R.string.auth_sign_in_required) }
            return
        }
        if (!preferences.saveExpiredAccountScope("") || !preferences.saveLocalOnly(false)) {
            host.mutableState.update { it.copy(accountError = R.string.auth_state_save_failed) }
            return
        }
        host.mutableState.update { it.copy(isAccountBusy = true, accountError = null) }
        val retired = host.connectionScope.coroutineContext[Job]
        host.stopForAccount(R.string.auth_sign_in_required, keepSession = active, keepClient = activeClient)
        host.viewModelScope.launch {
            try {
                retired?.join()
                val result = cancellableResult { activeClient.eraseAccount() }
                val error = result.exceptionOrNull()
                if (error is EraseException.Cancelled || error is EraseException.IdentityMismatch ||
                    error is EraseException.Reauthentication
                ) {
                    host.authSession = active
                    val restoreError = restoreConnection()
                    host.mutableState.update {
                        it.copy(
                            accountError = restoreError ?: when (error) {
                                is EraseException.Cancelled -> null
                                is EraseException.IdentityMismatch -> R.string.erasure_identity_mismatch
                                else -> R.string.erasure_reauthentication_failed
                            },
                        )
                    }
                } else {
                    publishErasure(result.getOrDefault(EraseState.UNCONFIRMED))
                }
            } finally {
                activeClient.close()
                if (host.authSession !== active && lockCleanupSession !== active) active.close()
                host.mutableState.update { it.copy(isAccountBusy = lockCleanupSession != null) }
            }
        }
    }

    fun removeDownloads() {
        val services = accountServices ?: return
        val state = host.mutableState.value
        val target = preferences.downloadTarget ?: return
        if (state.isAccountBusy || state.isSignedIn || state.erasure != null) return
        host.mutableState.update { it.copy(isAccountBusy = true) }
        host.viewModelScope.launch {
            val result =
                host.storageResult {
                    services.createStore(target.first, target.second).use { it.cacheEntries(emptyList()) }
                }
            if (result.isSuccess) preferences.saveDownloadTarget(null)
            host.mutableState.update {
                it.copy(
                    isAccountBusy = false,
                    canRemoveDownloads = result.isFailure,
                    accountError = if (result.isFailure) R.string.offline_cache_failed else null,
                )
            }
        }
    }

    fun rejectSession(active: EntryClient, failure: Throwable): Boolean {
        val session = host.authSession
        if (failure !is FieldlogException.Unauthenticated || host.client !== active || session == null) return false
        // Retain the scope for recovery, but never publish its notes or queue while locked.
        host.mutableState.value.accountScope?.let(preferences::saveExpiredAccountScope)
        lockAccount(session)
        return true
    }

    /** Leaves the current connection for the signed-out mode, locking the account if one is configured. */
    fun signedOut(session: AccountSession?): Boolean {
        if (host.mutableState.value.authIssuer.isNotEmpty()) return lockAccount(session)
        host.stopForAccount(R.string.auth_sign_in_required)
        enterSignedOut()
        return true
    }

    /** Shows the locked account, the separate local notebook, or the welcome screen. */
    fun enterSignedOut() {
        host.mutableState.update { it.copy(canRemoveDownloads = preferences.downloadTarget != null) }
        val expiredScope = preferences.expiredAccountScope.takeIf { host.mutableState.value.authIssuer.isNotEmpty() }
        when {
            !expiredScope.isNullOrEmpty() -> host.mutableState.update {
                it.copy(accountMode = AccountMode.SessionExpired)
            }

            preferences.localOnly -> {
                val error = host.connect(host.resolvedUrl(host.mutableState.value.backendOverride), local = true)
                if (error == null) {
                    host.startConnectionWork()
                } else {
                    host.mutableState.update { it.copy(accountMode = AccountMode.Local, refreshError = error) }
                }
            }

            else -> host.mutableState.update { it.copy(accountMode = AccountMode.Welcome) }
        }
    }

    /** Only the settings confirmation can start a new transfer, for the destination shown in that dialog. */
    fun confirmTransfer(destination: TransferDestination) {
        val current = host.mutableState.value
        if (destination != current.transferDestination || !current.hasDeviceNotes || current.isAccountBusy) return
        transferBatch(confirm = true)
    }

    /** Checks the notebook and resumes only an already authorized batch for the current store. */
    fun resumeTransfer() = transferBatch(confirm = false)

    private fun recoverAccountErasure(confirmResend: Boolean) {
        val current = host.mutableState.value
        val services = accountServices ?: return
        if (current.isAccountBusy) return
        host.mutableState.update { it.copy(checkingErasure = true, isAccountBusy = true) }
        host.viewModelScope.launch {
            val recovery = cancellableResult {
                if (services.erasurePending()) {
                    services.resumeErasure(
                        current.authIssuer,
                        host.resolvedUrl(current.backendOverride),
                        confirmResend,
                    )
                } else {
                    EraseState.NONE
                }
            }
            val result = recovery.getOrDefault(EraseState.UNCONFIRMED)
            host.mutableState.update { it.copy(checkingErasure = false, isAccountBusy = false) }
            if (result == EraseState.NONE) {
                host.mutableState.update { it.copy(erasure = null) }
                host.initializeConnection()
            } else {
                publishErasure(result)
                val error = when (recovery.exceptionOrNull()) {
                    is EraseException.IdentityMismatch -> R.string.erasure_retry_mismatch
                    is EraseException.Reauthentication -> R.string.erasure_retry_auth_failed
                    else -> null
                }
                host.mutableState.update { it.copy(accountError = error) }
            }
        }
    }

    private fun publishErasure(result: EraseState) {
        host.stopForAccount(R.string.auth_sign_in_required)
        host.mutableState.update { it.copy(erasure = result, accountMode = AccountMode.Welcome) }
    }

    private fun restoreConnection(): Int? {
        val error = host.connect(host.resolvedUrl(host.mutableState.value.backendOverride))
        if (error == null) {
            host.startConnectionWork()
        } else if (error == R.string.auth_sign_in_required) {
            if (!signedOut(host.authSession)) {
                return R.string.auth_state_save_failed
            }
        } else {
            val retainedScope = try {
                host.authSession?.accountScope()
            } catch (_: AuthException) {
                null
            }
            host.mutableState.update {
                it.copy(refreshError = error, accountScope = retainedScope, isSignedIn = retainedScope != null)
            }
        }
        return error
    }

    private fun forgetSignIn() {
        preferences.saveLocalOnly(false)
        preferences.saveExpiredAccountScope("")
    }

    private fun lockAccount(session: AccountSession?): Boolean {
        val saved = saveAccountPreferences(host.mutableState.value.authIssuer, signInRequired = true)
        if (saved) {
            host.stopForAccount(R.string.auth_sign_in_required)
            enterSignedOut()
        } else {
            host.stopForAccount(R.string.auth_state_save_failed, keepSession = session)
            host.mutableState.update {
                it.copy(isAccountBusy = session != null, accountError = R.string.auth_state_save_failed)
            }
            if (session != null) {
                lockCleanupSession = session
                host.viewModelScope.launch {
                    try {
                        session.signOut()
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        host.mutableState.update {
                            it.copy(accountError = R.string.auth_lock_failed, refreshError = R.string.auth_lock_failed)
                        }
                    } finally {
                        session.close()
                        lockCleanupSession = null
                        host.mutableState.update { it.copy(isAccountBusy = false) }
                    }
                }
            }
        }
        return saved
    }

    private fun accountChangeBlocked(): Boolean =
        host.mutableState.value.erasure != null || host.mutableState.value.editor != null ||
            host.mutableState.value.isDiscardingPending || host.isDraftSaving()

    private fun saveAccountPreferences(issuer: String, signInRequired: Boolean): Boolean {
        val saved = try {
            preferences.saveAccount(issuer, signInRequired)
        } catch (_: SecurityException) {
            false
        }
        if (saved || signInRequired) this.signInRequired = signInRequired
        return saved
    }

    /**
     * Lets another account take device notes that were waiting to move to the signed-out account.
     * A failure keeps them reserved for that account until it signs in again.
     */
    private suspend fun releaseTransfer(store: OfflineFieldlogStore?) {
        val notes = localNotes ?: return
        if (store == null) return
        cancellableResult {
            withContext(host.storageDispatcher) { notes.createClient().use { it.releaseTransfer(store) } }
        }
    }

    private fun transferBatch(confirm: Boolean) {
        val notes = localNotes ?: return
        val store = host.offlineStore ?: return
        if (host.mutableState.value.transferDestination == null || transferJob?.isActive == true) return
        host.mutableState.update { it.copy(isTransferring = true, transferError = null) }
        transferJob = host.connectionScope.launch {
            host.mutableState.first {
                !it.isSyncing && !it.isRefreshing && !it.isDiscardingPending &&
                    it.deletingId == null && !it.isRestoring && it.editor?.isSaving != true
            }
            try {
                val result = cancellableResult {
                    withContext(host.storageDispatcher) {
                        notes.createClient().use { notebook ->
                            val moved = cancellableResult {
                                if (confirm) notebook.confirmTransfer(store) else notebook.moveTo(store)
                            }
                            // A storage error may follow successful writes. Re-read both sides even on failure.
                            val remaining = cancellableResult {
                                notebook.listEntries().isNotEmpty() ||
                                    notes.createStore().use { it.pendingMetadata().isNotEmpty() }
                            }
                            val pending = cancellableResult { store.pendingMetadata() }
                            TransferBatch(moved, remaining, pending)
                        }
                    }
                }
                val batch = result.getOrNull()
                host.mutableState.update {
                    it.copy(
                        movedNotes = it.movedNotes + (batch?.moved?.getOrNull() ?: 0),
                        hasDeviceNotes = batch?.hasDeviceNotes?.getOrNull() == true,
                        pending = batch?.pending?.getOrNull() ?: it.pending,
                        transferError = if (batch == null || batch.moved.isFailure ||
                            batch.hasDeviceNotes.isFailure || batch.pending.isFailure
                        ) {
                            R.string.transfer_failed
                        } else {
                            null
                        },
                    )
                }
            } finally {
                if (currentCoroutineContext().isActive) {
                    host.mutableState.update { it.copy(isTransferring = false) }
                    host.requestSync()
                    host.continueOfflineWork()
                }
            }
        }
    }
}

internal fun isSecureUrl(value: String): Boolean = try {
    val url = URI(value)
    url.scheme.equals("https", ignoreCase = true) && !url.host.isNullOrEmpty() &&
        url.userInfo == null && url.rawQuery == null && url.rawFragment == null
} catch (_: URISyntaxException) {
    false
}

/** Whether [value] is an HTTP or HTTPS URL with a host and without credentials, a query, or a fragment. */
internal fun isHttpUrl(value: String): Boolean = try {
    val url = URI(value)
    (url.scheme.equals("https", ignoreCase = true) || url.scheme.equals("http", ignoreCase = true)) &&
        !url.host.isNullOrEmpty() && url.userInfo == null && url.rawQuery == null && url.rawFragment == null
} catch (_: URISyntaxException) {
    false
}

/** Like [accountErrorResource], but a cancelled sign-in is not an error. */
internal fun Throwable.accountErrorOrNull(): Int? =
    if (this is AuthException.Cancelled) null else accountErrorResource()

internal fun Throwable.accountErrorResource(): Int = when (this) {
    is DevelopmentTlsConfigurationException -> R.string.auth_development_tls_invalid
    is AuthException.Cancelled -> R.string.auth_cancelled
    is AuthException.NotSignedIn -> R.string.auth_sign_in_required
    is AuthException.InvalidCallback -> R.string.auth_invalid_callback
    is AuthException.Provider -> R.string.auth_provider_failed
    is AuthException.InvalidProvider -> R.string.auth_invalid_provider
    else -> R.string.auth_unavailable
}
