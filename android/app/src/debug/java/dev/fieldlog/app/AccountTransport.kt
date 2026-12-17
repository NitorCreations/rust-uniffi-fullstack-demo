package dev.fieldlog.app

import android.content.Context
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.AuthSession
import uniffi.fieldlog_core.DevelopmentTls
import uniffi.fieldlog_core.FieldlogClient
import uniffi.fieldlog_core.FieldlogException
import java.io.File
import java.io.IOException

internal class AccountTransport(
    private val context: Context,
    directory: File = context.noBackupFilesDir.resolve("development-tls"),
) {
    val development = loadDevelopmentTls(directory)

    fun createSession(issuer: String): AuthSession {
        val platform = AndroidAuthPlatform(context)
        val trust = development ?: return AuthSession(issuer, platform)
        return try {
            AuthSession.newWithDevelopmentTls(
                issuer,
                platform,
                trust,
            )
        } catch (error: AuthException.InvalidProvider) {
            throw DevelopmentTlsConfigurationException(error)
        }
    }

    fun createClient(url: String, session: AuthSession, scope: String): FieldlogClient {
        val trust = development ?: return FieldlogClient.newAuthenticatedForAccount(url, session, scope)
        return try {
            FieldlogClient.newAuthenticatedForAccountWithDevelopmentTls(url, session, scope, trust)
        } catch (error: FieldlogException.InvalidInput) {
            throw DevelopmentTlsConfigurationException(error)
        }
    }
}

internal fun loadDevelopmentTls(directory: File): DevelopmentTls? = try {
    if (!directory.exists()) {
        null
    } else {
        val originFile = directory.resolve("origin")
        val rootFile = directory.resolve("root.crt")
        if (!directory.isDirectory || !originFile.isFile || originFile.length() !in 1L..2_048L ||
            !rootFile.isFile || rootFile.length() !in 1L..65_536L
        ) {
            throw DevelopmentTlsConfigurationException()
        }
        val origin = originFile.readText().trim()
        val root = rootFile.readBytes()
        if (origin.isEmpty() || origin.toByteArray().size > 2_048 || root.isEmpty() || root.size > 65_536) {
            throw DevelopmentTlsConfigurationException()
        }
        DevelopmentTls(origin, root)
    }
} catch (error: IOException) {
    throw DevelopmentTlsConfigurationException(error)
} catch (error: SecurityException) {
    throw DevelopmentTlsConfigurationException(error)
}
