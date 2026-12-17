package dev.fieldlog.app

import android.content.Context
import uniffi.fieldlog_core.AccountProfile
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.AuthSession
import uniffi.fieldlog_core.EraseState
import uniffi.fieldlog_core.OfflineStore
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.accountErasurePending

internal interface AccountSession : AutoCloseable {
    fun accountScope(): String

    /** Display name and email from the verified ID token, for display only. */
    fun accountProfile(): AccountProfile

    /** Optional identity provider account page for managing credentials. */
    fun accountManagementUrl(): String?
    suspend fun signIn(intent: SignInIntent)
    suspend fun beginSignIn(intent: SignInIntent): String = error("Durable sign-in not supported")
    suspend fun completeSignIn(callbackUrl: String): Unit = error("Durable sign-in not supported")
    fun cancelPendingSignIn() = Unit
    suspend fun signOut()
}

internal interface AccountServices {
    val usesDurableSignIn: Boolean get() = false
    fun createSession(issuer: String): AccountSession
    fun launchBrowserSignIn(authorizationUrl: String) = Unit
    fun erasurePending(): Boolean
    suspend fun resumeErasure(issuer: String, url: String, confirmResend: Boolean): EraseState
    fun createClient(url: String, session: AccountSession, scope: String): EntryClient
    fun createStore(url: String, scope: String): OfflineFieldlogStore
}

internal class DevelopmentTlsConfigurationException(cause: Throwable? = null) : Exception(cause)

internal class AndroidAccountServices(context: Context) : AccountServices {
    private val applicationContext = context.applicationContext
    private val directory = applicationContext.noBackupFilesDir.resolve("offline").absolutePath

    override val usesDurableSignIn: Boolean = true

    override fun createSession(issuer: String): AccountSession {
        val transport = AccountTransport(applicationContext)
        return RustAccountSession(transport.createSession(issuer), transport)
    }

    override fun launchBrowserSignIn(authorizationUrl: String) {
        BrowserAuthorizationActivity.launchDurableSignIn(applicationContext, authorizationUrl)
    }

    override fun createClient(url: String, session: AccountSession, scope: String): EntryClient {
        val native = session as? RustAccountSession ?: throw AuthException.Platform()
        return RustEntryClient(native.transport.createClient(url, native.session, scope), directory)
    }

    override fun erasurePending() = accountErasurePending(directory)

    override suspend fun resumeErasure(issuer: String, url: String, confirmResend: Boolean): EraseState {
        val transport = AccountTransport(applicationContext)
        return transport.createSession(issuer).use { session ->
            if (confirmResend) {
                session.retryAccountErasure(directory, url, transport.development)
            } else {
                session.resumeAccountErasure(directory, url, transport.development)
            }
        }
    }

    override fun createStore(url: String, scope: String): OfflineFieldlogStore =
        RustOfflineFieldlogStore(OfflineStore.newForAccount(directory, url, scope))
}

private class RustAccountSession(val session: AuthSession, val transport: AccountTransport) : AccountSession {
    override fun accountScope() = session.accountScope()
    override fun accountProfile() = session.accountProfile()
    override fun accountManagementUrl() = session.accountManagementUrl()
    override suspend fun signIn(intent: SignInIntent) = session.signInWith(intent)
    override suspend fun beginSignIn(intent: SignInIntent) = session.beginSignIn(intent)
    override suspend fun completeSignIn(callbackUrl: String) = session.completeSignIn(callbackUrl)
    override fun cancelPendingSignIn() = session.cancelPendingSignIn()
    override suspend fun signOut() = session.signOut()
    override fun close() = session.close()
}
