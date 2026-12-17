package dev.fieldlog.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.fieldlog_core.AuthException
import java.io.File
import java.nio.file.Files
import java.security.ProviderException
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

class KeystoreAuthStoreRecoveryTest {
    @Test
    fun transientProviderFailurePreservesKeyAndCredentials() = withFakeStore { store, provider, _ ->
        store.save("first", "alpha")
        store.save("second", "beta")

        provider.transientFailure = true
        assertThrows(AuthException.Platform::class.java) { store.load("first") }
        assertThrows(AuthException.Platform::class.java) { store.save("third", "gamma") }
        assertEquals(0, provider.deleteCount)

        provider.transientFailure = false
        assertEquals("alpha", store.load("first"))
        assertEquals("beta", store.load("second"))
    }

    @Test
    fun singleCorruptCiphertextLeavesKeyAndOtherCredentialsIntact() = withFakeStore { store, provider, dir ->
        store.save("first", "alpha")
        val firstFile = credentialFiles(dir).single()
        store.save("second", "beta")

        val bytes = firstFile.readBytes()
        bytes[bytes.lastIndex] = (bytes.last().toInt() xor 0xFF).toByte()
        firstFile.writeBytes(bytes)

        assertThrows(AuthException.Platform::class.java) { store.load("first") }
        assertEquals(0, provider.deleteCount)
        assertEquals("beta", store.load("second"))
    }

    @Test
    fun permanentKeyCorruptionRecoversOnLoadAndSaveWithoutDroppingErasureFence() = withFakeStore { store, provider, _ ->
        store.save("session", "refresh-1")
        store.save("identity", "subject-1")
        store.save("session-erasing", "scope-1")

        provider.permanentFailure = true
        assertNull(store.load("session"))
        assertTrue(provider.deleteCount >= 1)
        assertThrows(AuthException.Platform::class.java) { store.load("session-erasing") }

        provider.permanentFailure = false
        store.save("session", "refresh-2")
        assertEquals("refresh-2", store.load("session"))
        assertNull(store.load("identity"))
        assertThrows(AuthException.Platform::class.java) { store.load("session-erasing") }

        store.clear("session-erasing")
        assertNull(store.load("session-erasing"))
        assertEquals("refresh-2", store.load("session"))
    }

    @Test
    fun interruptedRotationRecoversCleanlyOnRestart() = withFakeStore { store, provider, dir ->
        store.save("first", "one")
        store.save("second", "two")

        // Simulate process death right after rotating the key and deleting .key-epoch, before saving a new epoch.
        dir.resolve(".key-epoch").delete()
        provider.replaceKeyExternally()

        val reopened = KeystoreAuthStore(dir, "alias", provider) {}
        assertNull(reopened.load("first"))
        reopened.save("first", "reauthenticated")
        assertEquals("reauthenticated", reopened.load("first"))
        assertNull(reopened.load("second"))
    }

    private fun credentialFiles(directory: File) = directory.listFiles()!!.filterNot { it.name.startsWith(".") }

    private fun withFakeStore(test: (KeystoreAuthStore, FakeAuthKeyProvider, File) -> Unit) {
        val dir = Files.createTempDirectory("keystore-recovery-test-").toFile()
        val provider = FakeAuthKeyProvider()
        try {
            test(KeystoreAuthStore(dir, "alias", provider) {}, provider, dir)
        } finally {
            dir.deleteRecursively()
        }
    }
}

private class FakeAuthKeyProvider : AuthKeyProvider {
    private var key: SecretKey? = null
    var transientFailure = false
    var permanentFailure = false
    var deleteCount = 0

    override fun getKey(alias: String): SecretKey? {
        if (transientFailure) throw ProviderException("transient keystore outage")
        if (permanentFailure) throw PermanentKeyFailureException()
        return key
    }

    override fun generateKey(alias: String): SecretKey {
        if (transientFailure) throw ProviderException("transient keystore outage")
        return newAesKey().also { key = it }
    }

    override fun deleteKey(alias: String) {
        if (transientFailure) throw ProviderException("transient keystore outage")
        deleteCount += 1
        key = null
        permanentFailure = false
    }

    override fun isPermanentInvalidation(error: Throwable): Boolean = error is PermanentKeyFailureException

    fun replaceKeyExternally() {
        key = newAesKey()
    }

    private fun newAesKey(): SecretKey = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
}
