package org.dashfoundation.dashsdk.persistence

import android.security.keystore.UserNotAuthenticatedException
import org.dashfoundation.dashsdk.security.KeySecurityPolicy
import org.dashfoundation.dashsdk.security.KeystoreManager

/**
 * Identity-key "encryption" that round-trips: an RSA-shaped (256-byte,
 * empty-IV) blob holding the plaintext, under the auth-gated policy alias
 * with a fixed fingerprint, so [org.dashfoundation.dashsdk.security.WalletStorage]
 * reads take the fingerprint fast path and the cheap capability probe
 * accepts the blob on its shape and fingerprint. Shared by the JVM tests that
 * read stored identity keys back.
 */
internal class RoundTripKeystore : KeystoreManager(KeySecurityPolicy.AUTH_GATED) {
    override val keysAlias: String get() = KEYS_ALIAS_AUTH_GATED

    override fun effectiveKeySecurityPolicy() = keySecurityPolicy

    override fun keysAliasFingerprintOrNull(alias: String): String? =
        if (alias == KEYS_ALIAS_AUTH_GATED) FINGERPRINT else null

    override fun hasIdentityKeysKey(alias: String): Boolean = alias == KEYS_ALIAS_AUTH_GATED

    override fun encryptForIdentityKeys(plaintext: ByteArray): KeysAliasEncryptedBlob {
        val ciphertext = ByteArray(BLOB_BYTES)
        ciphertext[0] = plaintext.size.toByte()
        plaintext.copyInto(ciphertext, 1)
        return KeysAliasEncryptedBlob(
            EncryptedBlob(iv = ByteArray(0), ciphertext = ciphertext),
            keyFingerprint = FINGERPRINT,
            alias = KEYS_ALIAS_AUTH_GATED,
        )
    }

    /** Models a closed authentication window: every decrypt is refused. */
    var throwAuthOnDecrypt = false

    override fun decrypt(blob: EncryptedBlob, alias: String): ByteArray {
        if (throwAuthOnDecrypt) throw UserNotAuthenticatedException()
        return blob.ciphertext.copyOfRange(1, 1 + (blob.ciphertext[0].toInt() and 0xFF))
    }

    private companion object {
        const val FINGERPRINT = "round-trip-test"
        const val BLOB_BYTES = 2048 / 8
    }
}
