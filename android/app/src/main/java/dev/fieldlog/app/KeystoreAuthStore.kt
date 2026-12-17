package dev.fieldlog.app

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import uniffi.fieldlog_core.AuthException
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.charset.CodingErrorAction
import java.nio.file.Files
import java.nio.file.NoSuchFileException
import java.nio.file.StandardCopyOption
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.MessageDigest
import java.security.ProviderException
import java.security.SecureRandom
import java.security.UnrecoverableKeyException
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Distinguishes a permanently unusable Keystore alias from transient provider or I/O failures. */
internal class PermanentKeyFailureException(cause: Throwable? = null) : GeneralSecurityException(cause)

/** Abstraction over AndroidKeyStore so alias loss, invalidation, and transient errors are unit-testable. */
internal interface AuthKeyProvider {
    fun getKey(alias: String): SecretKey?
    fun generateKey(alias: String): SecretKey
    fun deleteKey(alias: String)
    fun isPermanentInvalidation(error: Throwable): Boolean
}

private object AndroidAuthKeyProvider : AuthKeyProvider {
    override fun getKey(alias: String): SecretKey? {
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val existing = try {
            keyStore.getKey(alias, null)
        } catch (error: UnrecoverableKeyException) {
            throw PermanentKeyFailureException(error)
        }
        return when (existing) {
            null -> null
            is SecretKey -> existing
            else -> throw PermanentKeyFailureException()
        }
    }

    override fun generateKey(alias: String): SecretKey {
        val parameters = KeyGenParameterSpec.Builder(
            alias,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(parameters)
            generateKey()
        }
    }

    override fun deleteKey(alias: String) {
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        if (keyStore.containsAlias(alias)) {
            keyStore.deleteEntry(alias)
        }
    }

    override fun isPermanentInvalidation(error: Throwable): Boolean {
        var current: Throwable? = error
        while (current != null) {
            if (current is KeyPermanentlyInvalidatedException ||
                current is UnrecoverableKeyException ||
                current is PermanentKeyFailureException
            ) {
                return true
            }
            current = current.cause
        }
        return false
    }
}

internal class KeystoreAuthStore(
    private val directory: File,
    private val keyAlias: String,
    private val keyProvider: AuthKeyProvider = AndroidAuthKeyProvider,
    private val syncDirectory: (File) -> Unit = ::syncDirectoryWithOs,
) {
    constructor(context: Context) : this(
        File(context.noBackupFilesDir, "FieldlogAuth"),
        "dev.fieldlog.app.auth",
    )

    fun load(key: String): String? = synchronized(lock) {
        storageOperation {
            val destination = fileForKey(key)
            val encrypted = try {
                Files.readAllBytes(destination.toPath())
            } catch (_: NoSuchFileException) {
                return@storageOperation null
            }
            if (encrypted.size < HEADER_BYTES + TAG_BYTES || encrypted[0] != FORMAT_VERSION) {
                throw AuthException.Platform()
            }
            val fileEpoch = encrypted.copyOfRange(1, 1 + EPOCH_BYTES)
            val iv = encrypted.copyOfRange(1 + EPOCH_BYTES, HEADER_BYTES)
            val secret = try {
                keyProvider.getKey(keyAlias)
            } catch (error: PermanentKeyFailureException) {
                return@storageOperation recoverUnreadableKey(key, destination, deleteAlias = true)
            } ?: return@storageOperation recoverUnreadableKey(key, destination, deleteAlias = false)

            val liveEpoch = readEpoch()
            if (liveEpoch == null || !liveEpoch.contentEquals(fileEpoch)) {
                return@storageOperation recoverStaleCiphertext(key, destination)
            }

            val cipher = Cipher.getInstance(TRANSFORMATION)
            try {
                cipher.init(Cipher.DECRYPT_MODE, secret, GCMParameterSpec(TAG_BYTES * 8, iv))
            } catch (error: GeneralSecurityException) {
                if (keyProvider.isPermanentInvalidation(error)) {
                    return@storageOperation recoverUnreadableKey(key, destination, deleteAlias = true)
                }
                throw error
            }
            cipher.updateAAD(aadFor(key, fileEpoch))
            val value = cipher.doFinal(encrypted, HEADER_BYTES, encrypted.size - HEADER_BYTES)
            Charsets.UTF_8.newDecoder()
                .onMalformedInput(CodingErrorAction.REPORT)
                .onUnmappableCharacter(CodingErrorAction.REPORT)
                .decode(ByteBuffer.wrap(value))
                .toString()
        }
    }

    fun save(key: String, value: String): Unit = synchronized(lock) {
        storageOperation {
            val (cipher, epoch) = initEncryptCipher()
            if (cipher.iv.size != IV_BYTES) throw AuthException.Platform()
            cipher.updateAAD(aadFor(key, epoch))
            val encrypted =
                byteArrayOf(FORMAT_VERSION) + epoch + cipher.iv + cipher.doFinal(value.toByteArray(Charsets.UTF_8))
            atomicWrite(fileForKey(key), encrypted)
        }
    }

    fun clear(key: String) = synchronized(lock) {
        storageOperation {
            val destination = fileForKey(key)
            Files.deleteIfExists(temporaryFor(destination).toPath())
            Files.deleteIfExists(destination.toPath())
            // Confirm the unlink before the core can remove its durable cleanup obligation.
            syncDirectory(directory)
        }
    }

    private fun initEncryptCipher(): Pair<Cipher, ByteArray> {
        var (key, epoch) = existingOrFreshKeyAndEpoch()
        val cipher = Cipher.getInstance(TRANSFORMATION)
        try {
            cipher.init(Cipher.ENCRYPT_MODE, key)
            return cipher to epoch
        } catch (error: GeneralSecurityException) {
            if (!keyProvider.isPermanentInvalidation(error)) throw error
        }
        val rotated = rotateKeyAndEpoch()
        key = rotated.first
        epoch = rotated.second
        val retryCipher = Cipher.getInstance(TRANSFORMATION)
        retryCipher.init(Cipher.ENCRYPT_MODE, key)
        return retryCipher to epoch
    }

    private fun existingOrFreshKeyAndEpoch(): Pair<SecretKey, ByteArray> {
        val existing = try {
            keyProvider.getKey(keyAlias)
        } catch (_: PermanentKeyFailureException) {
            return rotateKeyAndEpoch(deleteExisting = true)
        }
        if (existing == null) return rotateKeyAndEpoch(deleteExisting = false)
        val epoch = readEpoch() ?: writeFreshEpoch()
        return existing to epoch
    }

    private fun rotateKeyAndEpoch(deleteExisting: Boolean = true): Pair<SecretKey, ByteArray> {
        // Clear the epoch marker before rotating the alias so an interrupted rotation is always detected on restart.
        deleteEpochIfPresent()
        if (deleteExisting) keyProvider.deleteKey(keyAlias)
        val key = keyProvider.generateKey(keyAlias)
        val epoch = writeFreshEpoch()
        return key to epoch
    }

    private fun recoverUnreadableKey(key: String, destination: File, deleteAlias: Boolean): String? {
        if (isErasureFenceKey(key)) throw AuthException.Platform()
        deleteEpochIfPresent()
        if (deleteAlias) keyProvider.deleteKey(keyAlias)
        Files.deleteIfExists(temporaryFor(destination).toPath())
        Files.deleteIfExists(destination.toPath())
        syncDirectory(directory)
        return null
    }

    private fun recoverStaleCiphertext(key: String, destination: File): String? {
        if (isErasureFenceKey(key)) throw AuthException.Platform()
        Files.deleteIfExists(temporaryFor(destination).toPath())
        Files.deleteIfExists(destination.toPath())
        syncDirectory(directory)
        return null
    }

    private fun epochFile(): File = File(directory, EPOCH_FILE_NAME)

    private fun readEpoch(): ByteArray? {
        val bytes = try {
            Files.readAllBytes(epochFile().toPath())
        } catch (_: NoSuchFileException) {
            return null
        }
        return bytes.takeIf { it.size == EPOCH_BYTES }
    }

    private fun writeFreshEpoch(): ByteArray {
        val epoch = ByteArray(EPOCH_BYTES).also(secureRandom::nextBytes)
        atomicWrite(epochFile(), epoch)
        return epoch
    }

    private fun deleteEpochIfPresent() {
        val file = epochFile()
        Files.deleteIfExists(temporaryFor(file).toPath())
        Files.deleteIfExists(file.toPath())
        syncDirectory(directory)
    }

    private fun atomicWrite(destination: File, content: ByteArray) {
        Files.createDirectories(directory.toPath())
        // Scope the staging file to its target so cleanup can remove a write interrupted by process death.
        val temporary = temporaryFor(destination).toPath()
        try {
            FileOutputStream(temporary.toFile()).use {
                it.write(content)
                it.fd.sync()
            }
            Files.move(
                temporary,
                destination.toPath(),
                StandardCopyOption.ATOMIC_MOVE,
                StandardCopyOption.REPLACE_EXISTING,
            )
            syncDirectory(directory)
        } finally {
            Files.deleteIfExists(temporary)
        }
    }

    private fun temporaryFor(destination: File) = File(directory, ".${destination.name}.tmp")

    private fun fileForKey(key: String): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(key.toByteArray(Charsets.UTF_8))
        return File(directory, Base64.getUrlEncoder().withoutPadding().encodeToString(digest))
    }

    private fun aadFor(key: String, epoch: ByteArray): ByteArray =
        key.toByteArray(Charsets.UTF_8) + byteArrayOf(0) + epoch

    private fun isErasureFenceKey(key: String): Boolean = key.endsWith(ERASURE_FENCE_SUFFIX)

    private inline fun <T> storageOperation(operation: () -> T): T = try {
        operation()
    } catch (error: AuthException) {
        throw error
    } catch (_: ErrnoException) {
        throw AuthException.Platform()
    } catch (_: IOException) {
        throw AuthException.Platform()
    } catch (_: GeneralSecurityException) {
        throw AuthException.Platform()
    } catch (_: ProviderException) {
        throw AuthException.Platform()
    } catch (_: SecurityException) {
        throw AuthException.Platform()
    }

    private companion object {
        val lock = Any()
        val secureRandom = SecureRandom()
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val EPOCH_FILE_NAME = ".key-epoch"
        const val ERASURE_FENCE_SUFFIX = "-erasing"
        const val EPOCH_BYTES = 8
        const val IV_BYTES = 12
        const val TAG_BYTES = 16
        const val HEADER_BYTES = 1 + EPOCH_BYTES + IV_BYTES
        const val FORMAT_VERSION: Byte = 2
    }
}

private fun syncDirectoryWithOs(directory: File) {
    val fd = try {
        Os.open(directory.absolutePath, OsConstants.O_RDONLY, 0)
    } catch (error: ErrnoException) {
        if (error.errno == OsConstants.ENOENT) return
        throw error
    }
    try {
        Os.fsync(fd)
    } finally {
        Os.close(fd)
    }
}
