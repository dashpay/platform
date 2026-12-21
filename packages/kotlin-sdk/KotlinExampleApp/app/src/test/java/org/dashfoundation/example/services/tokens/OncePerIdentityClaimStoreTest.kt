package org.dashfoundation.example.services.tokens

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [OncePerIdentityClaimStore.isAlreadyClaimed]: a claim Platform refused
 * because the identity already claimed the once-per-identity distribution
 * is recognised by its consensus code, never by error text.
 */
class OncePerIdentityClaimStoreTest {

    @Test
    fun `should recognise the already-claimed rejection by its consensus code`() {
        val rejection = claimFailure(consensusCode = 40722, consensusKind = STATE_KIND)
        assertTrue(OncePerIdentityClaimStore.isAlreadyClaimed(rejection))
        // Wrapped by a caller on the way up, the SDK error is still found.
        assertTrue(
            OncePerIdentityClaimStore.isAlreadyClaimed(RuntimeException("claim failed", rejection)),
        )
    }

    @Test
    fun `should not read another consensus rejection as the already-claimed one`() {
        // `TokenNotForDirectSale`, the state error one code below.
        assertFalse(
            OncePerIdentityClaimStore.isAlreadyClaimed(
                claimFailure(consensusCode = 40721, consensusKind = STATE_KIND),
            ),
        )
    }

    @Test
    fun `should never read error text as the already-claimed rejection`() {
        // A failure that was not a consensus rejection, whatever its message
        // says: the code as a number of its own, the sentence rs-dpp renders,
        // and the digits inside a timestamp.
        listOf(
            "consensus error 40722: claim rejected",
            "Token claim error: identity 'a' already claimed the " +
                "once-per-identity distribution of token 'b' at 100",
            "Token mint past max supply: 1758140722000",
        ).forEach { message ->
            assertFalse(
                message,
                OncePerIdentityClaimStore.isAlreadyClaimed(
                    DashSdkError.fromNative(DashSDKException(UNKNOWN_WALLET_ERROR, message)),
                ),
            )
            assertFalse(
                message,
                OncePerIdentityClaimStore.isAlreadyClaimed(IllegalStateException(message)),
            )
        }
    }

    /** What `wallet.tokens.claim` throws for a claim Platform rejected. */
    private fun claimFailure(consensusCode: Int, consensusKind: Int): DashSdkError =
        DashSdkError.fromNative(
            DashSDKException(
                UNKNOWN_WALLET_ERROR,
                "Token operation failed: Token claim failed: state transition broadcast error",
                consensusCode,
                consensusKind,
            ),
        )

    private companion object {
        /** `PlatformWalletFFIResultCode::ErrorUnknown`, as the JNI bridge throws it. */
        const val UNKNOWN_WALLET_ERROR = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 99

        /** `PlatformWalletFFIConsensusErrorKind::State`. */
        const val STATE_KIND = 4
    }
}
