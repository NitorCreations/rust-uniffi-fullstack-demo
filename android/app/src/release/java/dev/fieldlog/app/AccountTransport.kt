package dev.fieldlog.app

import android.content.Context
import uniffi.fieldlog_core.AuthSession
import uniffi.fieldlog_core.DevelopmentTls
import uniffi.fieldlog_core.FieldlogClient

internal class AccountTransport(private val context: Context) {
    val development: DevelopmentTls? get() = null

    fun createSession(issuer: String): AuthSession = AuthSession(
        issuer = issuer,
        platform = AndroidAuthPlatform(context),
    )

    fun createClient(url: String, session: AuthSession, scope: String): FieldlogClient =
        FieldlogClient.newAuthenticatedForAccount(url, session, scope)
}
