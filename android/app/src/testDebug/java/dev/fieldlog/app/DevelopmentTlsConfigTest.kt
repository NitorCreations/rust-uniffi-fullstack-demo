package dev.fieldlog.app

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class DevelopmentTlsConfigTest {
    @get:Rule
    val temporary = TemporaryFolder()

    @Test
    fun missingConfigurationUsesTheNormalTrustStore() {
        assertNull(loadDevelopmentTls(File(temporary.root, "development-tls")))
    }

    @Test
    fun requiresBothBoundedNonemptyFiles() {
        val directory = temporary.newFolder()
        val origin = directory.resolve("origin")
        val root = directory.resolve("root.crt")
        assertThrows(DevelopmentTlsConfigurationException::class.java) { loadDevelopmentTls(directory) }
        origin.writeText("https://localhost:8443\n")
        assertThrows(DevelopmentTlsConfigurationException::class.java) { loadDevelopmentTls(directory) }
        root.writeText("")
        assertThrows(DevelopmentTlsConfigurationException::class.java) { loadDevelopmentTls(directory) }
        root.writeBytes(ByteArray(65_537))
        assertThrows(DevelopmentTlsConfigurationException::class.java) { loadDevelopmentTls(directory) }
        root.writeText("public certificate")
        origin.writeText(" \n ")
        assertThrows(DevelopmentTlsConfigurationException::class.java) { loadDevelopmentTls(directory) }
    }

    @Test
    fun loadsTheConfiguredOriginAndPublicCertificate() {
        val directory = temporary.newFolder()
        val root = "synthetic public certificate\n".toByteArray()
        directory.resolve("origin").writeText(" https://localhost:8443\n")
        directory.resolve("root.crt").writeBytes(root)

        val trust = requireNotNull(loadDevelopmentTls(directory))
        assertEquals("https://localhost:8443", trust.origin)
        assertArrayEquals(root, trust.rootPem)
    }
}
