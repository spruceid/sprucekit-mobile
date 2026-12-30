package com.spruceid.mobile.sdk

import android.content.Context
import android.os.UserManager
import android.util.Base64
import android.util.Log
import com.spruceid.mobile.sdk.KeyManager
import com.spruceid.mobile.toolkit.StorageManagerException
import com.spruceid.mobile.toolkit.StorageManagerInterface
import java.io.File
import java.io.FileNotFoundException
import java.security.SecureRandom
import javax.crypto.AEADBadTagException
import kotlin.coroutines.resume
import kotlin.coroutines.suspendCoroutine

class StorageManager(val context: Context) : StorageManagerInterface {
    /// Function: add
    ///
    /// Adds a key-value pair to storage.  Should the key already exist, the value will be
    /// replaced.
    ///
    /// Arguments:
    /// key - The key to add
    /// value - The value to add under the key
    override suspend fun add(key: String, value: ByteArray) {
        val encryptedValue = encryptHybrid(value)
        context.openFileOutput(filename(key), 0).use {
            it.write(encryptedValue)
            it.close()
        }
    }

    /// Function: get
    ///
    /// Retrieves the value from storage identified by key.
    ///
    /// Reads both stored formats: hybrid values, and legacy `<iv>;<ciphertext>` values, which
    /// SDK versions before 0.11.2 wrote and which are never rewritten.
    ///
    /// Returns null if no value is stored under the key. Throws
    /// StorageManagerException.CouldNotDecryptValue when the stored bytes are unusable: they are
    /// in neither format, or decryption finds that they do not match the key (a tag mismatch).
    /// Throws StorageManagerException.InternalException when the value cannot be read now but
    /// may still be good: the file exists but cannot be opened, the storage is locked, or the
    /// Keystore cannot decrypt for another reason, such as a missing key or a Keystore error.
    ///
    /// Arguments:
    /// key - The key to retrieve
    override suspend fun get(key: String): ByteArray? {
        val bytes: ByteArray
        try {
            context.openFileInput(filename(key)).use {
                bytes = it.readBytes()
                it.close()
            }
        } catch (e: FileNotFoundException) {
            // `openFileInput` throws this for any open failure, such as a permission error or too
            // many open files, so the value is missing only when the file is.
            if (isAbsent(key)) return null
            Log.w(TAG, "a stored value could not be opened")
            throw StorageManagerException.InternalException()
        }

        try {
            return if (isHybridFormat(bytes)) {
                decryptHybrid(bytes)
            } else {
                decrypt(bytes)
            }
        } catch (e: UnusableValueException) {
            // The key is not logged: a scoped key embeds the scope, which can identify the user.
            Log.w(TAG, "a stored value is unusable: ${e.cause?.javaClass?.name ?: "bad format"}")
            throw StorageManagerException.CouldNotDecryptValue()
        } catch (e: Exception) {
            Log.w(TAG, "the Keystore could not decrypt a stored value: ${e.javaClass.name}")
            throw StorageManagerException.InternalException()
        }
    }

    /// True when no file is stored under the key and the storage is available. Credential-encrypted
    /// storage hides its files until the user unlocks the device once after a restart, so an
    /// absent file there means nothing before that.
    private fun isAbsent(key: String): Boolean {
        if (File(context.filesDir, filename(key)).exists()) return false
        if (context.isDeviceProtectedStorage) return true
        val userManager = context.getSystemService(Context.USER_SERVICE) as? UserManager
        return userManager?.isUserUnlocked ?: true
    }

    /// The stored bytes cannot be decrypted with any key: a bad format, or a tag mismatch.
    private class UnusableValueException(message: String, cause: Throwable? = null) :
        Exception(message, cause)

    /// Function: remove
    ///
    /// Removes a key-value pair from storage by key.
    ///
    /// Arguments:
    /// key - The key to remove
    override suspend fun remove(key: String) {
        File(context.filesDir, filename(key)).delete()
    }

    /// Function: list
    ///
    /// Lists all key-value pair in storage
    override suspend fun list(): List<String> {
        val list = context.filesDir.list() ?: throw Exception("cannot list stored objects")

        return list.mapNotNull {
            if (it.startsWith(FILENAME_PREFIX)) {
                it.substring(FILENAME_PREFIX.length + 1)
            } else {
                null
            }
        }
    }

    companion object {
        private const val B64_FLAGS = Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP
        private const val KEY_NAME = "sprucekit/datastore"
        private const val HYBRID_PREFIX = "HYBRID|"
        private const val TAG = "sprucekit"

        /// Length of the AES-GCM IVs the Keystore and `encryptWithDirectKey` generate.
        private const val GCM_IV_LENGTH = 12

        /// Decodes one Base64 part of a stored value.
        private fun decodePart(part: String): ByteArray = try {
            Base64.decode(part, B64_FLAGS)
        } catch (e: IllegalArgumentException) {
            throw UnusableValueException("a part is not valid Base64", e)
        }

        /// Decodes the Base64 IV of a stored value and checks its length.
        private fun decodeIv(part: String): ByteArray {
            val iv = decodePart(part)
            if (iv.size != GCM_IV_LENGTH) {
                throw UnusableValueException("an IV has ${iv.size} bytes")
            }
            return iv
        }

        /// Decrypts with the Keystore key. A tag mismatch means the stored bytes do not match
        /// the key; any other failure comes from the Keystore and is passed on as is.
        private fun keystoreDecrypt(
            keyManager: KeyManager,
            iv: ByteArray,
            encrypted: ByteArray
        ): ByteArray = try {
            keyManager.decryptPayload(KEY_NAME, iv, encrypted)
        } catch (e: AEADBadTagException) {
            throw UnusableValueException("tag mismatch", e)
        }

        /// Function: isHybridFormat
        ///
        /// Efficiently detects if the encrypted data uses hybrid format by checking the prefix.
        /// Only converts the minimum necessary bytes to string for performance.
        ///
        /// Arguments:
        /// bytes - The encrypted data to analyze
        ///
        /// Returns:
        /// true if hybrid format, false if not hybrid format
        private fun isHybridFormat(bytes: ByteArray): Boolean {
            if (bytes.size < HYBRID_PREFIX.length) {
                return false
            }

            val prefixBytes = bytes.sliceArray(0 until HYBRID_PREFIX.length)
            val prefixString = try {
                prefixBytes.decodeToString()
            } catch (e: Exception) {
                return false
            }

            return prefixString == HYBRID_PREFIX
        }

        /// Function: encryptHybrid
        ///
        /// Encrypts large payloads using hybrid encryption (envelope pattern).
        /// Android Keystore protects only a 32-byte AES key, data is encrypted with software AES.
        ///
        /// Arguments:
        /// value - The byte array value to be encrypted
        private suspend fun encryptHybrid(value: ByteArray): ByteArray {
            return suspendCoroutine { continuation ->
                val keyManager = KeyManager()
                if (!keyManager.keyExists(KEY_NAME)) {
                    keyManager.generateEncryptionKey(KEY_NAME)
                }

                // Generate random 256-bit AES key for data encryption
                val dataKey = ByteArray(32)
                SecureRandom().nextBytes(dataKey)

                // Encrypt payload with software AES using data key
                val (dataIv, encryptedData) = keyManager.encryptWithDirectKey(dataKey, value)

                // Encrypt data key with Android Keystore
                val (keyIv, encryptedDataKey) = keyManager.encryptPayload(KEY_NAME, dataKey)

                // Combine everything in format: HYBRID|<key_iv>|<encrypted_key>|<data_iv>|<encrypted_data>
                val keyIvB64 = Base64.encodeToString(keyIv, B64_FLAGS)
                val encKeyB64 = Base64.encodeToString(encryptedDataKey, B64_FLAGS)
                val dataIvB64 = Base64.encodeToString(dataIv, B64_FLAGS)
                val encDataB64 = Base64.encodeToString(encryptedData, B64_FLAGS)

                val result = "HYBRID|$keyIvB64|$encKeyB64|$dataIvB64|$encDataB64".toByteArray()
                continuation.resume(result)
            }
        }

        /// Function: decrypt
        ///
        /// Decrypts the legacy `<iv>;<ciphertext>` format.
        /// Throws UnusableValueException if the value does not have exactly two parts, a part is
        /// not valid Base64, the IV has the wrong length, or the tag does not match. Throws other
        /// exceptions when the Keystore key is missing or the Keystore fails.
        ///
        /// Arguments:
        /// value - The byte array to be decrypted
        private suspend fun decrypt(value: ByteArray): ByteArray {
            return suspendCoroutine { continuation ->
                val decoded = value.decodeToString().split(";")
                if (decoded.size != 2) {
                    throw UnusableValueException("Invalid legacy format - expected 2 parts, got ${decoded.size}")
                }
                val iv = decodeIv(decoded[0])
                val encrypted = decodePart(decoded[1])
                val keyManager = KeyManager()
                if (!keyManager.keyExists(KEY_NAME)) {
                    throw Exception("Cannot retrieve values before creating encryption keys")
                }
                val decrypted = keystoreDecrypt(keyManager, iv, encrypted)
                continuation.resume(decrypted)
            }
        }

        /// Function: decryptHybrid
        ///
        /// Decrypts hybrid format for maximum performance.
        /// Only the 32-byte AES key is decrypted with Android Keystore, data with software AES.
        /// Throws UnusableValueException if the value is not in the hybrid format or its bytes
        /// cannot be decrypted with any key. Throws other exceptions when the Keystore key is
        /// missing or the Keystore fails.
        ///
        /// Arguments:
        /// value - The byte array to be decrypted
        private suspend fun decryptHybrid(value: ByteArray): ByteArray {
            return suspendCoroutine { continuation ->
                // Parse hybrid format: HYBRID|<key_iv>|<encrypted_key>|<data_iv>|<encrypted_data>
                val dataString = value.decodeToString()
                if (!dataString.startsWith(HYBRID_PREFIX)) {
                    throw UnusableValueException("Not hybrid format - doesn't start with $HYBRID_PREFIX")
                }

                val parts = dataString.split("|")
                if (parts.size != 5) {
                    throw UnusableValueException("Invalid hybrid format - expected 5 parts, got ${parts.size}")
                }

                val keyIv = decodeIv(parts[1])
                val encryptedKey = decodePart(parts[2])
                val dataIv = decodeIv(parts[3])
                val encryptedData = decodePart(parts[4])

                val keyManager = KeyManager()
                if (!keyManager.keyExists(KEY_NAME)) {
                    throw Exception("Cannot retrieve values before creating encryption keys")
                }

                // Decrypt data key with Android Keystore
                val dataKey = keystoreDecrypt(keyManager, keyIv, encryptedKey)

                // Decrypt payload with software AES. It does not use the Keystore, so any
                // failure here comes from the stored bytes.
                val decryptedData = try {
                    keyManager.decryptWithDirectKey(dataKey, dataIv, encryptedData)
                } catch (e: Exception) {
                    throw UnusableValueException("the data does not decrypt", e)
                }

                continuation.resume(decryptedData)
            }
        }

        private const val FILENAME_PREFIX = "sprucekit:datastore"

        private fun filename(filename: String) = "$FILENAME_PREFIX:$filename"
    }
}
