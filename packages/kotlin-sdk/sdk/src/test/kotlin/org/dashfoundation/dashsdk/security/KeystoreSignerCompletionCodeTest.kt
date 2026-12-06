package org.dashfoundation.dashsdk.security

import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.UserNotAuthenticatedException
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import javax.crypto.BadPaddingException

/**
 * Pins the sign-path completion-code classification (#4060 round-2 finding
 * 2): a `KeyPermanentlyInvalidatedException` — the key was invalidated by
 * biometric/credential re-enrollment and cannot sign until re-derived —
 * must surface as the TYPED `SIGNER_ERROR_CODE_KEY_UNAVAILABLE` on the
 * FIRST attempt (→ platform-wallet code 31 →
 * `DashSdkError.PlatformWallet.SigningKeyUnavailable`), never as an opaque
 * generic failure. Classification is a pure companion function because the
 * full [KeystoreSigner] cannot be constructed on the JVM (its constructor
 * creates a native signer handle); Robolectric supplies the
 * `android.security.keystore` exception types.
 */
@RunWith(RobolectricTestRunner::class)
class KeystoreSignerCompletionCodeTest {

    @Test
    fun keyPermanentlyInvalidatedClassifiesAsKeyUnavailable() {
        assertEquals(
            SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
            KeystoreSigner.completionErrorCodeFor(KeyPermanentlyInvalidatedException()),
        )
    }

    @Test
    fun otherSignFailuresStayGeneric() {
        assertEquals(
            SignerNative.SIGNER_ERROR_CODE_GENERIC,
            KeystoreSigner.completionErrorCodeFor(IllegalStateException("boom")),
        )
        assertEquals(
            SignerNative.SIGNER_ERROR_CODE_GENERIC,
            KeystoreSigner.completionErrorCodeFor(BadPaddingException("wrong key")),
        )
        // A closed auth window is handled by the biometric-gate retry; an
        // unhandled one is a generic failure, NOT a missing key — the key
        // exists and opens after auth.
        assertEquals(
            SignerNative.SIGNER_ERROR_CODE_GENERIC,
            KeystoreSigner.completionErrorCodeFor(UserNotAuthenticatedException()),
        )
    }

    /**
     * Rust's `NotFound` from the stored-key sign (the stored private key is
     * not the key's, or not of the size its type takes) means the signer has
     * no usable private key for the key: the typed key-unavailable code, so
     * key selection moves on instead of reporting an opaque failure.
     */
    @Test
    fun shouldClassifyAStoredKeyThatIsNotTheKeysAsKeyUnavailable() {
        assertEquals(
            SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
            KeystoreSigner.storedKeySignErrorCodeFor(
                DashSDKException(
                    DashSDKException.CODE_NOT_FOUND,
                    "No private key of the ML_DSA_65 key: invalid signature public key",
                ),
            ),
        )
    }

    /**
     * Rust's `CryptoError` from the stored-key sign is a failed signature with
     * a private key that is the key's: the key is there, so the failure stays
     * generic and is not reported as a missing key.
     */
    @Test
    fun shouldKeepAFailedSignatureGeneric() {
        assertEquals(
            SignerNative.SIGNER_ERROR_CODE_GENERIC,
            KeystoreSigner.storedKeySignErrorCodeFor(
                DashSDKException(
                    DashSDKException.CODE_CRYPTO_ERROR,
                    "Failed to sign for the ML_DSA_65 key: signing failed",
                ),
            ),
        )
    }

    /**
     * Every other FFI code from the stored-key sign stays generic:
     * `InvalidParameter` (1, a key type Rust does not sign that way) and
     * `InternalError` (99) are not a missing key.
     */
    @Test
    fun shouldKeepOtherStoredKeySignFailuresGeneric() {
        for (code in listOf(1, 99)) {
            assertEquals(
                "code $code",
                SignerNative.SIGNER_ERROR_CODE_GENERIC,
                KeystoreSigner.storedKeySignErrorCodeFor(DashSDKException(code, "refused")),
            )
        }
    }
}
