package dev.fieldlog.app

import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test
import uniffi.fieldlog_core.AuthException
import java.nio.file.Files
import java.security.KeyStore
import java.util.UUID

class KeystoreAuthStoreTest {
    @Test
    fun persistsEncryptedValuesAndDeletesOnlyTheRequestedKey() = withStore { store, directory, alias ->
        assertNull(store.load("first"))
        store.save("first", "synthetic-refresh-token")
        val firstFile = credentialFiles(directory).single()
        assertFalse(firstFile.readBytes().toString(Charsets.ISO_8859_1).contains("synthetic-refresh-token"))
        store.save("second", "another-value")

        val reopened = KeystoreAuthStore(directory, alias)
        assertEquals("synthetic-refresh-token", reopened.load("first"))
        assertEquals("another-value", reopened.load("second"))
        reopened.save("first", "replacement-å")
        assertEquals("replacement-å", store.load("first"))
        reopened.clear("first")
        reopened.clear("first")
        assertNull(reopened.load("first"))
        assertEquals("another-value", reopened.load("second"))
    }

    @Test
    fun retriesFailedCredentialCleanupIncludingInterruptedWritesWithoutClearingOtherKeys() = withStore {
            store,
            dir,
            alias,
        ->
        store.save("account", "token")
        val credential = credentialFiles(dir).single()
        val staging = dir.resolve(".${credential.name}.tmp")
        check(staging.mkdir())
        val obstacle = staging.resolve("obstacle").apply { writeText("synthetic") }
        store.save("other", "preserved")
        assertThrows(AuthException.Platform::class.java) { store.clear("account") }
        check(obstacle.delete())
        val reopened = KeystoreAuthStore(dir, alias)
        reopened.clear("account")
        assertFalse(staging.exists())
        assertNull(reopened.load("account"))
        assertEquals("preserved", reopened.load("other"))
    }

    @Test
    fun detectsCorruptionAndCiphertextMovedBetweenKeysWithoutInvalidatingOtherKeys() = withStore {
            store,
            directory,
            _,
        ->
        store.save("first", "one")
        val firstFile = credentialFiles(directory).single()
        store.save("second", "two")
        val secondFile = credentialFiles(directory).single { it != firstFile }
        store.save("third", "three")

        secondFile.writeBytes(firstFile.readBytes())
        assertThrows(AuthException.Platform::class.java) { store.load("second") }
        val corrupted = firstFile.readBytes()
        corrupted[corrupted.lastIndex] = (corrupted.last().toInt() xor 1).toByte()
        firstFile.writeBytes(corrupted)
        assertThrows(AuthException.Platform::class.java) { store.load("first") }
        assertEquals("three", store.load("third"))
    }

    @Test
    fun recoversFromMissingKeystoreAliasWhilePreservingErasureFence() = withStore { store, directory, alias ->
        store.save("first", "one")
        store.save("second", "two")
        store.save("account-erasing", "scope-a")
        KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(alias)

        assertNull(store.load("first"))
        assertThrows(AuthException.Platform::class.java) { store.load("account-erasing") }

        store.save("first", "reauthenticated")
        assertEquals("reauthenticated", store.load("first"))
        assertNull(store.load("second"))
        assertThrows(AuthException.Platform::class.java) { store.load("account-erasing") }

        store.clear("account-erasing")
        assertNull(store.load("account-erasing"))
        assertEquals("reauthenticated", store.load("first"))
    }

    private fun credentialFiles(directory: java.io.File) = directory.listFiles()!!.filterNot { it.name.startsWith(".") }

    private fun withStore(test: (KeystoreAuthStore, java.io.File, String) -> Unit) {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "auth-test-").toFile()
        val alias = "dev.fieldlog.app.test.${UUID.randomUUID()}"
        try {
            test(KeystoreAuthStore(directory, alias), directory, alias)
        } finally {
            KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(alias)
            directory.deleteRecursively()
        }
    }
}
