package dev.fieldlog.app

import android.util.Base64
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertThrows
import org.junit.Test
import java.nio.file.Files
import java.security.KeyStore
import javax.net.ssl.TrustManagerFactory
import javax.net.ssl.X509TrustManager

class DevelopmentTlsTransportTest {
    @Test
    fun nativeConstructorsEnforceTheConfiguredOriginAndCertificate() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "tls-test-").toFile()
        try {
            val factory = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm())
            factory.init(null as KeyStore?)
            val root = factory.trustManagers.filterIsInstance<X509TrustManager>().single().acceptedIssuers.first()
            val pem = "-----BEGIN CERTIFICATE-----\n" +
                Base64.encodeToString(root.encoded, Base64.DEFAULT) +
                "-----END CERTIFICATE-----\n"
            directory.resolve("origin").writeText("https://localhost:8443\n")
            directory.resolve("root.crt").writeText(pem)
            val transport = AccountTransport(context, directory)
            val issuer = uniffi.fieldlog_core.nativeIssuer()
            if (issuer != "https://localhost:8443") {
                assertThrows(DevelopmentTlsConfigurationException::class.java) {
                    transport.createSession("https://localhost:8443")
                }
                return
            }
            val session = transport.createSession(issuer)
            try {
                assertThrows(DevelopmentTlsConfigurationException::class.java) {
                    transport.createClient("https://localhost:9443", session, "synthetic-scope")
                }
                assertThrows(DevelopmentTlsConfigurationException::class.java) {
                    transport.createSession("https://localhost:9443")
                }
            } finally {
                session.close()
            }

            directory.resolve("root.crt").writeText("not a certificate")
            assertThrows(DevelopmentTlsConfigurationException::class.java) {
                AccountTransport(context, directory).createSession("https://localhost:8443")
            }
        } finally {
            directory.deleteRecursively()
        }
    }
}
