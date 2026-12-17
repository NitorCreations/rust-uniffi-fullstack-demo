package dev.fieldlog.app

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.FieldlogException

class ConnectFailureTest {
    @Test
    fun eachConnectionStepReportsItsOwnFailures() {
        val cases = listOf(
            Triple(ConnectStep.Session, DevelopmentTlsConfigurationException(), R.string.auth_development_tls_invalid),
            Triple(ConnectStep.Session, AuthException.InvalidProvider(), R.string.auth_invalid_provider),
            Triple(ConnectStep.Session, IllegalStateException(), R.string.auth_unavailable),
            Triple(ConnectStep.AccountScope, AuthException.NotSignedIn(), R.string.auth_sign_in_required),
            Triple(ConnectStep.AccountScope, AuthException.Provider(), R.string.auth_provider_failed),
            Triple(ConnectStep.AccountScope, IllegalStateException(), R.string.auth_unavailable),
            Triple(ConnectStep.Client, DevelopmentTlsConfigurationException(), R.string.auth_development_tls_invalid),
            Triple(ConnectStep.Client, FieldlogException.InvalidInput("no host"), R.string.backend_url_invalid),
            Triple(ConnectStep.Client, FieldlogException.Unauthenticated(), R.string.auth_sign_in_required),
            Triple(ConnectStep.Client, FieldlogException.Network("offline"), R.string.backend_config_error),
            Triple(ConnectStep.OfflineStore, IllegalStateException(), R.string.offline_setup_failed),
        )
        for ((step, error, expected) in cases) {
            assertEquals("$step ${error::class.simpleName}", expected, connectFailure(step, error))
        }
    }
}
