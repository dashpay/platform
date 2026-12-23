package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.ShieldedTokenIdentityNative

// Token shielded pool operations an identity signs and pays for: the deposits
// into a token's pool (shield, purchase, mint) and the spends of the wallet's
// notes there with the fee paid by an identity (transfer, unshield, burn).
// Ports of the same-named Swift methods in
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerShieldedSync.swift`,
// kept in their own file. Only meaningful on a shielded build
// ([org.dashfoundation.dashsdk.Sdk.hasShielded]).
//
// Rust decides everything: that the network serves the transition, that the
// token has a pool, which notes are spent and how many one batch carries,
// which key signs, whether the identity holds the credits for the fee, and
// when a shielded sync should look for the result. Each call signs with the
// identity's AUTHENTICATION key at CRITICAL level through this manager's
// identity signer ([PlatformWalletManager.signerHandle]), as its other token
// transitions do; the spends also take this manager's mnemonic resolver
// ([PlatformWalletManager.mnemonicResolverHandle]) for the spend authority
// over the notes.
//
// Each call broadcasts, so it runs through [opReturningCompletedResult]: a
// caller cancelled while the native call runs still gets the completed
// result. Errors are read as for [PlatformWalletManager.shieldedTokenTransfer]:
// [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
// (and the other "result not known" errors) mean the operation may have
// gone through, so do not repeat it before a shielded sync has settled it.
// [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedIdentityDebitPending]
// means an earlier deposit of this token from this identity is still
// unsettled and this one was never sent. Any other error was raised before
// anything was sent and carries Rust's reason.

/** A token position is a u16 on the Rust side: refuse one that does not fit before the native call. */
private fun requireShieldedTokenPosition(tokenPosition: Int) {
    require(tokenPosition in 0..0xFFFF) {
        "tokenPosition must be in 0..65535, got $tokenPosition"
    }
}

private fun requireShieldedTokenIds(walletId: ByteArray, identityId: ByteArray, contractId: ByteArray) {
    require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
    require(identityId.size == 32) { "identityId must be exactly 32 bytes, got ${identityId.size}" }
    require(contractId.size == 32) { "contractId must be exactly 32 bytes, got ${contractId.size}" }
}

/**
 * Send [amount] of the token at [tokenPosition] of [contractId] from the
 * notes of [account] in that token's shielded pool to the Orchard address
 * [recipientRaw43] in the same pool, with the fee paid in credits by
 * [identityId]: a batch carrying `TokenTransition::ShieldedTransfer`. Unlike
 * [PlatformWalletManager.shieldedTokenTransfer], no note of the credit pool
 * is spent; the identity's token balance does not change. The change goes
 * back to the account. Platform meters the fee; there is no fee quote for
 * this kind.
 *
 * Returning means the nullifiers of the spent token notes were proved
 * spent. That does not prove this transfer paid [recipientRaw43]: another
 * spend of the same notes leaves the same evidence. The notes stay reserved,
 * and [PlatformWalletManager.shieldedTokenPoolBalances] shows them as
 * pending, until a shielded sync has seen them spent. No shielded activity
 * row is written.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenTransferFromIdentity`.
 *
 * @param amount tokens to send, in the token's smallest unit.
 * @param recipientRaw43 the recipient's raw 43-byte Orchard payment address.
 * @param account the ZIP-32 shielded account whose notes are spent.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenTransferFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientRaw43: ByteArray,
    amount: ULong,
    account: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    require(recipientRaw43.size == 43) {
        "recipientRaw43 must be exactly 43 bytes, got ${recipientRaw43.size}"
    }
    requireShieldedTokenPosition(tokenPosition)
    mapNativeErrors {
        ShieldedTokenIdentityNative.transferFromIdentity(
            managerHandle,
            walletId,
            mnemonicResolverHandle,
            account,
            identityId,
            contractId,
            tokenPosition,
            recipientRaw43,
            amount.toLong(),
            signerHandle,
        )
    }
}

/**
 * Move [amount] of the token at [tokenPosition] of [contractId] from the
 * notes of [account] in that token's shielded pool into the token balance of
 * [recipientIdentityId] (any identity, [identityId] included), with the fee
 * paid in credits by [identityId]. Unlike
 * [PlatformWalletManager.shieldedTokenUnshield], no note of the credit pool
 * is spent. The change goes back to the account.
 *
 * Returning means the proof the unshield came back with shows the
 * recipient's token balance; that does not prove this unshield changed it.
 * The notes stay reserved until a shielded sync has seen them spent. No
 * shielded activity row is written.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenUnshieldFromIdentity`.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenUnshieldFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientIdentityId: ByteArray,
    amount: ULong,
    account: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    require(recipientIdentityId.size == 32) {
        "recipientIdentityId must be exactly 32 bytes, got ${recipientIdentityId.size}"
    }
    requireShieldedTokenPosition(tokenPosition)
    mapNativeErrors {
        ShieldedTokenIdentityNative.unshieldFromIdentity(
            managerHandle,
            walletId,
            mnemonicResolverHandle,
            account,
            identityId,
            contractId,
            tokenPosition,
            recipientIdentityId,
            amount.toLong(),
            signerHandle,
        )
    }
}

/**
 * Burn [amount] of the token at [tokenPosition] of [contractId] from the
 * notes of [account] in that token's shielded pool, with the fee paid in
 * credits by [identityId]. The pool and the token's total supply both fall
 * by [amount]; no identity's balance changes, and a burn cannot be undone.
 * Rust refuses a token whose manual burning rule does not let [identityId]
 * burn by itself. The change goes back to the account.
 *
 * Returning means the nullifiers of the spent notes were proved spent; that
 * does not prove this burn spent them. The notes stay reserved until a
 * shielded sync has seen them spent. No shielded activity row is written.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentity`.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    account: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    mapNativeErrors {
        ShieldedTokenIdentityNative.burnFromPoolFromIdentity(
            managerHandle,
            walletId,
            mnemonicResolverHandle,
            account,
            identityId,
            contractId,
            tokenPosition,
            amount.toLong(),
            signerHandle,
        )
    }
}

/**
 * Move [amount] of the token at [tokenPosition] of [contractId] from
 * [identityId]'s token balance into the token's shielded pool, as one note
 * for [shieldedAccount]'s default Orchard address: a batch carrying
 * `TokenTransition::Shield`. The identity pays the fee in credits. Rust
 * watches the pool by itself.
 *
 * Returns the identity's token balance that the result proof shows. The note
 * appears in [PlatformWalletManager.shieldedTokenPoolBalances] once a
 * shielded sync finds it. Once a sync has found it, a further call is a new
 * shield that moves [amount] again.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenShieldFromIdentity`.
 *
 * @param amount tokens to shield, in the token's smallest unit.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenShieldFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    shieldedAccount: Int = 0,
): ULong = teardownGate.opReturningCompletedResult {
    require(shieldedAccount >= 0) { "shieldedAccount must be non-negative, got $shieldedAccount" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    mapNativeErrors {
        ShieldedTokenIdentityNative.shieldFromIdentity(
            managerHandle,
            walletId,
            shieldedAccount,
            identityId,
            contractId,
            tokenPosition,
            amount.toLong(),
            signerHandle,
        )
    }.toULong()
}

/**
 * [identityId] buys [tokenCount] of the token at [tokenPosition] of
 * [contractId] at its direct purchase price with its credits, and the tokens
 * become one note for [shieldedAccount]'s default Orchard address in the
 * token's shielded pool: a batch carrying `TokenTransition::DirectPurchaseToPool`.
 * The identity's token balance does not change.
 *
 * [totalAgreedPrice] is the most the buyer agrees to pay for the whole count,
 * in credits, passed to Rust as given: Platform charges the scheduled price
 * when it is no more than that and refuses the purchase otherwise (after the
 * broadcast, so that refusal reads as the unconfirmed error).
 *
 * Returning means the result proof showed the token's pool, not that the
 * note is there yet: it appears in
 * [PlatformWalletManager.shieldedTokenPoolBalances] once a shielded sync
 * finds it.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentity`.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    tokenCount: ULong,
    totalAgreedPrice: ULong,
    shieldedAccount: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    require(shieldedAccount >= 0) { "shieldedAccount must be non-negative, got $shieldedAccount" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    mapNativeErrors {
        ShieldedTokenIdentityNative.purchaseToPoolFromIdentity(
            managerHandle,
            walletId,
            shieldedAccount,
            identityId,
            contractId,
            tokenPosition,
            tokenCount.toLong(),
            totalAgreedPrice.toLong(),
            signerHandle,
        )
    }
}

/**
 * [identityId] mints [amount] of the token at [tokenPosition] of
 * [contractId] into the token's shielded pool, as one note for
 * [shieldedAccount]'s default Orchard address. The identity pays the fee in
 * credits. Rust refuses a token whose configuration does not let this
 * identity mint into the pool by itself.
 *
 * [publicNote] is the mint's optional public note, passed to Rust as given;
 * null or an empty string means none. A note holding a NUL character is
 * refused, since it cannot cross as a C string whole.
 *
 * Returning means the result proof showed the token's pool, not that the
 * note is there yet: it appears in
 * [PlatformWalletManager.shieldedTokenPoolBalances] once a shielded sync
 * finds it.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenMintToPoolFromIdentity`.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenMintToPoolFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    publicNote: String? = null,
    shieldedAccount: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    require(shieldedAccount >= 0) { "shieldedAccount must be non-negative, got $shieldedAccount" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    mapNativeErrors {
        ShieldedTokenIdentityNative.mintToPoolFromIdentity(
            managerHandle,
            walletId,
            shieldedAccount,
            identityId,
            contractId,
            tokenPosition,
            amount.toLong(),
            publicNote,
            signerHandle,
        )
    }
}
