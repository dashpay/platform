package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.ffi.TokenPriceTiersNative
import org.dashfoundation.dashsdk.ffi.TokensNative

/**
 * The JNI calls behind the token writes of [Tokens], as one seam so unit tests can stand in for
 * the native library, which JVM tests never load. Production uses [Jni].
 *
 * Each takes what its export takes: a write that returns nothing takes `wantWaitResult` and
 * returns the evidence text when it was asked for and written; a write that returns a value takes
 * `waitResultOut`, null for none or a one-element array that receives the text
 * (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface TokenWritesNative {
    fun mint(
        walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
        issuedToIdentityId: ByteArray?, amount: Long, publicNote: String?,
        groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
        signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String?

    fun burn(
        walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
        amount: Long, publicNote: String?,
        groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
        signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String?

    fun transfer(
        walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
        recipientId: ByteArray, amount: Long, publicNote: String?,
        signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String?

    /** Freeze, unfreeze and destroy frozen funds: [kind] picks the export. */
    fun frozenFunds(
        kind: FrozenFundsAction, walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray,
        tokenPosition: Int, frozenIdentityId: ByteArray, publicNote: String?,
        groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
        signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
    ): String?

    /** Pause and resume: [pause] picks the export. */
    fun emergency(
        pause: Boolean, walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray,
        tokenPosition: Int, publicNote: String?,
        groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
        signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun setPrice(
        walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
        pricePerToken: Long, publicNote: String?,
        groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
        signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun setPriceTiers(
        walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
        minimumAmounts: LongArray, pricesPerToken: LongArray, publicNote: String?,
        groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
        signerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun purchase(
        walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
        amount: Long, expectedTotalCost: Long, signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun claim(
        walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
        distributionType: Int, publicNote: String?, signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun updateConfig(
        walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
        changeItemTag: Int, changeItemPayloadJson: String, publicNote: String?,
        groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
        signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String?

    /** The three writes over a frozen balance. */
    enum class FrozenFundsAction { FREEZE, UNFREEZE, DESTROY }

    /** [TokensNative]'s and [TokenPriceTiersNative]'s exports. */
    object Jni : TokenWritesNative {
        override fun mint(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            issuedToIdentityId: ByteArray?, amount: Long, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = TokensNative.tokenMint(
            walletHandle, identityId, tokenContractId, tokenPosition, issuedToIdentityId, amount, publicNote,
            groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
            signingKeyId, signerHandle, waitResultOut,
        )

        override fun burn(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            amount: Long, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = TokensNative.tokenBurn(
            walletHandle, identityId, tokenContractId, tokenPosition, amount, publicNote,
            groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
            signingKeyId, signerHandle, waitResultOut,
        )

        override fun transfer(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            recipientId: ByteArray, amount: Long, publicNote: String?,
            signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = TokensNative.tokenTransfer(
            walletHandle, identityId, tokenContractId, tokenPosition, recipientId, amount, publicNote,
            signingKeyId, signerHandle, waitResultOut,
        )

        override fun frozenFunds(
            kind: FrozenFundsAction, walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray,
            tokenPosition: Int, frozenIdentityId: ByteArray, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = when (kind) {
            FrozenFundsAction.FREEZE -> TokensNative.tokenFreeze(
                walletHandle, identityId, tokenContractId, tokenPosition, frozenIdentityId, publicNote,
                groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
                signingKeyId, signerHandle, wantWaitResult,
            )
            FrozenFundsAction.UNFREEZE -> TokensNative.tokenUnfreeze(
                walletHandle, identityId, tokenContractId, tokenPosition, frozenIdentityId, publicNote,
                groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
                signingKeyId, signerHandle, wantWaitResult,
            )
            FrozenFundsAction.DESTROY -> TokensNative.tokenDestroyFrozenFunds(
                walletHandle, identityId, tokenContractId, tokenPosition, frozenIdentityId, publicNote,
                groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
                signingKeyId, signerHandle, wantWaitResult,
            )
        }

        override fun emergency(
            pause: Boolean, walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray,
            tokenPosition: Int, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = if (pause) {
            TokensNative.tokenPause(
                walletHandle, identityId, tokenContractId, tokenPosition, publicNote,
                groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
                signingKeyId, signerHandle, wantWaitResult,
            )
        } else {
            TokensNative.tokenResume(
                walletHandle, identityId, tokenContractId, tokenPosition, publicNote,
                groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
                signingKeyId, signerHandle, wantWaitResult,
            )
        }

        override fun setPrice(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            pricePerToken: Long, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = TokensNative.tokenSetPrice(
            walletHandle, identityId, tokenContractId, tokenPosition, pricePerToken, publicNote,
            groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
            signingKeyId, signerHandle, wantWaitResult,
        )

        override fun setPriceTiers(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            minimumAmounts: LongArray, pricesPerToken: LongArray, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signerHandle: Long, wantWaitResult: Boolean,
        ): String? = TokenPriceTiersNative.setPriceTiers(
            walletHandle, identityId, tokenContractId, tokenPosition, minimumAmounts, pricesPerToken, publicNote,
            groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
            signerHandle, wantWaitResult,
        )

        override fun purchase(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            amount: Long, expectedTotalCost: Long, signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = TokensNative.tokenPurchase(
            walletHandle, identityId, tokenContractId, tokenPosition, amount, expectedTotalCost,
            signingKeyId, signerHandle, wantWaitResult,
        )

        override fun claim(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            distributionType: Int, publicNote: String?, signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = TokensNative.tokenClaim(
            walletHandle, identityId, tokenContractId, tokenPosition, distributionType, publicNote,
            signingKeyId, signerHandle, wantWaitResult,
        )

        override fun updateConfig(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            changeItemTag: Int, changeItemPayloadJson: String, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = TokensNative.tokenUpdateConfigAndRefresh(
            walletHandle, identityId, tokenContractId, tokenPosition, changeItemTag, changeItemPayloadJson, publicNote,
            groupInfoKind, groupInfoPosition, groupInfoActionId, groupInfoActionIsProposer,
            signingKeyId, signerHandle, waitResultOut,
        )
    }
}
