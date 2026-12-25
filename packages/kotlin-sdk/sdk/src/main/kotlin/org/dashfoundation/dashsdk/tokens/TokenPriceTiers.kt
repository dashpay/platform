package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.TokenPriceTiersNative
import org.dashfoundation.dashsdk.wallet.op

/**
 * One tier of a tiered direct-purchase price schedule
 * (`TokenPricingSchedule::SetPrices` in rs-dpp): buying at least
 * [minimumAmount] tokens costs [pricePerToken] credits per token, up to the
 * next tier. Swift `TokenPriceTier`.
 */
data class TokenPriceTier(
    /** The smallest purchase, in raw token units, this tier applies to. */
    val minimumAmount: ULong,
    /** Credits per token from [minimumAmount] up to the next tier. */
    val pricePerToken: ULong,
)

/**
 * Set a tiered direct-purchase price schedule for the token at
 * [tokenPosition] on [tokenContractId]: each tier gives the price per token
 * from its [TokenPriceTier.minimumAmount] up, and the smallest minimum is the
 * minimum purchase. [groupAction] selects single-signer or group-action
 * semantics.
 *
 * The tiers are sent as given, in the order given. Platform validates the
 * schedule (it refuses an empty one) and its refusal is thrown with the
 * consensus code; the one refusal made before the broadcast is the wallet's,
 * for two tiers with the same minimum amount. To clear the schedule or set
 * one flat price call [Tokens.setPrice]. Rust picks the signing key, as for
 * the Swift call, so there is no `signingKeyId`.
 *
 * Port of Swift `ManagedPlatformWallet.tokenSetPriceTiers`
 * (`PlatformWallet/Tokens/TokenActions.swift`), over
 * `platform_wallet_token_set_price_tiers`.
 */
suspend fun Tokens.setPriceTiers(
    identityId: ByteArray,
    tokenContractId: ByteArray,
    tokenPosition: Int,
    tiers: List<TokenPriceTier>,
    publicNote: String? = null,
    groupAction: GroupAction = GroupAction.None,
    signerHandle: Long,
): Unit = gate.op {
    val g = groupAction.flatten()
    mapNativeErrors {
        TokenPriceTiersNative.setPriceTiers(
            walletHandle, identityId, tokenContractId, tokenPosition,
            LongArray(tiers.size) { tiers[it].minimumAmount.toNativeLongBits() },
            LongArray(tiers.size) { tiers[it].pricePerToken.toNativeLongBits() },
            publicNote, g.kind, g.position, g.actionId, g.actionIsProposer, signerHandle,
        )
    }
}
