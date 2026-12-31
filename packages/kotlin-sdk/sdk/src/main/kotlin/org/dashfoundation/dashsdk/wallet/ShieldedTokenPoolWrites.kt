package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.ShieldedTokenIdentityNative
import org.dashfoundation.dashsdk.ffi.ShieldedTokenPoolNative
import org.dashfoundation.dashsdk.ffi.ShieldedTokenPurchaseNative

// The bodies the nine writes of a token's shielded pool share with their `...WithWaitResult`
// twin: the three paid from the credit pool (a purchase into the pool, a transfer and an unshield
// with a shielded fee) and the six an identity signs (a shield, a purchase and a mint into the
// pool, and a transfer, an unshield and a burn with the fee paid by the identity). Each is the
// plain form's call; the plain form asks for no evidence, its twin for it. They run inside the
// teardown gate their caller opens, so the checks, the native call and the reading of the result
// keep the order they had: a manager's handles are read after the arguments were checked.

/**
 * The JNI calls of the writes of a token's shielded pool, one seam so unit tests can stand in for
 * the native library, which JVM tests never load. Production uses [Jni]. A write that returns
 * nothing takes `wantWaitResult` and returns the evidence text; the shield, which returns the
 * identity's token balance, takes `waitResultOut`, null for none or a one-element array that
 * receives the text (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList", "TooManyFunctions")
internal interface ShieldedTokenPoolWritesNative {
    fun purchaseFromPool(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
        tokenPosition: Int, tokenCount: Long, totalAgreedPrice: Long, wantWaitResult: Boolean,
    ): String?

    fun transfer(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
        tokenPosition: Int, recipientRaw43: ByteArray, amount: Long, wantWaitResult: Boolean,
    ): String?

    fun unshield(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
        tokenPosition: Int, recipientIdentityId: ByteArray, amount: Long, wantWaitResult: Boolean,
    ): String?

    fun transferFromIdentity(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
        contractId: ByteArray, tokenPosition: Int, recipientRaw43: ByteArray, amount: Long,
        identitySignerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun unshieldFromIdentity(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
        contractId: ByteArray, tokenPosition: Int, recipientIdentityId: ByteArray, amount: Long,
        identitySignerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun burnFromPoolFromIdentity(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
        contractId: ByteArray, tokenPosition: Int, amount: Long, identitySignerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    fun shieldFromIdentity(
        managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
        contractId: ByteArray, tokenPosition: Int, amount: Long, identitySignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long

    fun purchaseToPoolFromIdentity(
        managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
        contractId: ByteArray, tokenPosition: Int, tokenCount: Long, totalAgreedPrice: Long,
        identitySignerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun mintToPoolFromIdentity(
        managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
        contractId: ByteArray, tokenPosition: Int, amount: Long, publicNote: String?,
        identitySignerHandle: Long, wantWaitResult: Boolean,
    ): String?

    /** [ShieldedTokenPurchaseNative]'s, [ShieldedTokenPoolNative]'s and [ShieldedTokenIdentityNative]'s exports. */
    object Jni : ShieldedTokenPoolWritesNative {
        override fun purchaseFromPool(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
            tokenPosition: Int, tokenCount: Long, totalAgreedPrice: Long, wantWaitResult: Boolean,
        ): String? = ShieldedTokenPurchaseNative.purchaseFromPoolV2(
            managerHandle, walletId, resolverHandle, account, contractId, tokenPosition, tokenCount,
            totalAgreedPrice, wantWaitResult,
        )

        override fun transfer(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
            tokenPosition: Int, recipientRaw43: ByteArray, amount: Long, wantWaitResult: Boolean,
        ): String? = ShieldedTokenPoolNative.transferV2(
            managerHandle, walletId, resolverHandle, account, contractId, tokenPosition, recipientRaw43, amount,
            wantWaitResult,
        )

        override fun unshield(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
            tokenPosition: Int, recipientIdentityId: ByteArray, amount: Long, wantWaitResult: Boolean,
        ): String? = ShieldedTokenPoolNative.unshieldV2(
            managerHandle, walletId, resolverHandle, account, contractId, tokenPosition, recipientIdentityId,
            amount, wantWaitResult,
        )

        override fun transferFromIdentity(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, recipientRaw43: ByteArray, amount: Long,
            identitySignerHandle: Long, wantWaitResult: Boolean,
        ): String? = ShieldedTokenIdentityNative.transferFromIdentityV2(
            managerHandle, walletId, resolverHandle, account, identityId, contractId, tokenPosition,
            recipientRaw43, amount, identitySignerHandle, wantWaitResult,
        )

        override fun unshieldFromIdentity(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, recipientIdentityId: ByteArray, amount: Long,
            identitySignerHandle: Long, wantWaitResult: Boolean,
        ): String? = ShieldedTokenIdentityNative.unshieldFromIdentityV2(
            managerHandle, walletId, resolverHandle, account, identityId, contractId, tokenPosition,
            recipientIdentityId, amount, identitySignerHandle, wantWaitResult,
        )

        override fun burnFromPoolFromIdentity(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, amount: Long, identitySignerHandle: Long,
            wantWaitResult: Boolean,
        ): String? = ShieldedTokenIdentityNative.burnFromPoolFromIdentityV2(
            managerHandle, walletId, resolverHandle, account, identityId, contractId, tokenPosition, amount,
            identitySignerHandle, wantWaitResult,
        )

        override fun shieldFromIdentity(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, amount: Long, identitySignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): Long = ShieldedTokenIdentityNative.shieldFromIdentityV2(
            managerHandle, walletId, shieldedAccount, identityId, contractId, tokenPosition, amount,
            identitySignerHandle, waitResultOut,
        )

        override fun purchaseToPoolFromIdentity(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, tokenCount: Long, totalAgreedPrice: Long,
            identitySignerHandle: Long, wantWaitResult: Boolean,
        ): String? = ShieldedTokenIdentityNative.purchaseToPoolFromIdentityV2(
            managerHandle, walletId, shieldedAccount, identityId, contractId, tokenPosition, tokenCount,
            totalAgreedPrice, identitySignerHandle, wantWaitResult,
        )

        override fun mintToPoolFromIdentity(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, amount: Long, publicNote: String?,
            identitySignerHandle: Long, wantWaitResult: Boolean,
        ): String? = ShieldedTokenIdentityNative.mintToPoolFromIdentityV2(
            managerHandle, walletId, shieldedAccount, identityId, contractId, tokenPosition, amount, publicNote,
            identitySignerHandle, wantWaitResult,
        )
    }
}

/** A token position is a u16 on the Rust side: refuse one that does not fit before the native call. */
private fun requireShieldedTokenPosition(tokenPosition: Int) {
    require(tokenPosition in 0..0xFFFF) {
        "tokenPosition must be in 0..65535, got $tokenPosition"
    }
}

private fun requireTokenPoolIds(walletId: ByteArray, contractId: ByteArray) {
    require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
    require(contractId.size == 32) { "contractId must be exactly 32 bytes, got ${contractId.size}" }
}

private fun requireShieldedTokenIds(walletId: ByteArray, identityId: ByteArray, contractId: ByteArray) {
    require(walletId.size == 32) { "walletId must be exactly 32 bytes, got ${walletId.size}" }
    require(identityId.size == 32) { "identityId must be exactly 32 bytes, got ${identityId.size}" }
    require(contractId.size == 32) { "contractId must be exactly 32 bytes, got ${contractId.size}" }
}

private fun requireRecipientRaw43(recipientRaw43: ByteArray) {
    require(recipientRaw43.size == 43) {
        "recipientRaw43 must be exactly 43 bytes, got ${recipientRaw43.size}"
    }
}

private fun requireRecipientIdentityId(recipientIdentityId: ByteArray) {
    require(recipientIdentityId.size == 32) {
        "recipientIdentityId must be exactly 32 bytes, got ${recipientIdentityId.size}"
    }
}

/** The body of `PlatformWalletManager.shieldedTokenPurchaseFromPool` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedTokenPurchaseFromPool(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    tokenCount: ULong,
    totalAgreedPrice: ULong,
    account: Int,
    wantWaitResult: Boolean,
    native: ShieldedTokenPoolWritesNative,
): String? {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireTokenPoolIds(walletId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.purchaseFromPool(
            managerHandle, walletId, resolverHandle(), account, contractId, tokenPosition, tokenCount.toLong(),
            totalAgreedPrice.toLong(), wantWaitResult,
        )
    }
}

/** The body of `PlatformWalletManager.shieldedTokenTransfer` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedTokenTransfer(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientRaw43: ByteArray,
    amount: ULong,
    account: Int,
    wantWaitResult: Boolean,
    native: ShieldedTokenPoolWritesNative,
): String? {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireTokenPoolIds(walletId, contractId)
    requireRecipientRaw43(recipientRaw43)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.transfer(
            managerHandle, walletId, resolverHandle(), account, contractId, tokenPosition, recipientRaw43,
            amount.toLong(), wantWaitResult,
        )
    }
}

/** The body of `PlatformWalletManager.shieldedTokenUnshield` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedTokenUnshield(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientIdentityId: ByteArray,
    amount: ULong,
    account: Int,
    wantWaitResult: Boolean,
    native: ShieldedTokenPoolWritesNative,
): String? {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireTokenPoolIds(walletId, contractId)
    requireRecipientIdentityId(recipientIdentityId)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.unshield(
            managerHandle, walletId, resolverHandle(), account, contractId, tokenPosition, recipientIdentityId,
            amount.toLong(), wantWaitResult,
        )
    }
}

/** The body of `PlatformWalletManager.shieldedTokenTransferFromIdentity` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedTokenTransferFromIdentity(
    managerHandle: Long,
    resolverHandle: () -> Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientRaw43: ByteArray,
    amount: ULong,
    account: Int,
    wantWaitResult: Boolean,
    native: ShieldedTokenPoolWritesNative,
): String? {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireRecipientRaw43(recipientRaw43)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.transferFromIdentity(
            managerHandle, walletId, resolverHandle(), account, identityId, contractId, tokenPosition,
            recipientRaw43, amount.toLong(), signerHandle(), wantWaitResult,
        )
    }
}

/** The body of `PlatformWalletManager.shieldedTokenUnshieldFromIdentity` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedTokenUnshieldFromIdentity(
    managerHandle: Long,
    resolverHandle: () -> Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientIdentityId: ByteArray,
    amount: ULong,
    account: Int,
    wantWaitResult: Boolean,
    native: ShieldedTokenPoolWritesNative,
): String? {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireRecipientIdentityId(recipientIdentityId)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.unshieldFromIdentity(
            managerHandle, walletId, resolverHandle(), account, identityId, contractId, tokenPosition,
            recipientIdentityId, amount.toLong(), signerHandle(), wantWaitResult,
        )
    }
}

/** The body of `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentity` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedTokenBurnFromPoolFromIdentity(
    managerHandle: Long,
    resolverHandle: () -> Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    account: Int,
    wantWaitResult: Boolean,
    native: ShieldedTokenPoolWritesNative,
): String? {
    require(account >= 0) { "account must be non-negative, got $account" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.burnFromPoolFromIdentity(
            managerHandle, walletId, resolverHandle(), account, identityId, contractId, tokenPosition,
            amount.toLong(), signerHandle(), wantWaitResult,
        )
    }
}

/**
 * The body of `PlatformWalletManager.shieldedTokenShieldFromIdentity` and its twin: the
 * identity's token balance the result proof shows.
 */
@Suppress("LongParameterList")
internal fun sendShieldedTokenShieldFromIdentity(
    managerHandle: Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    shieldedAccount: Int,
    waitResultOut: Array<String?>?,
    native: ShieldedTokenPoolWritesNative,
): ULong {
    require(shieldedAccount >= 0) { "shieldedAccount must be non-negative, got $shieldedAccount" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.shieldFromIdentity(
            managerHandle, walletId, shieldedAccount, identityId, contractId, tokenPosition, amount.toLong(),
            signerHandle(), waitResultOut,
        )
    }.toULong()
}

/** The body of `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentity` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedTokenPurchaseToPoolFromIdentity(
    managerHandle: Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    tokenCount: ULong,
    totalAgreedPrice: ULong,
    shieldedAccount: Int,
    wantWaitResult: Boolean,
    native: ShieldedTokenPoolWritesNative,
): String? {
    require(shieldedAccount >= 0) { "shieldedAccount must be non-negative, got $shieldedAccount" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.purchaseToPoolFromIdentity(
            managerHandle, walletId, shieldedAccount, identityId, contractId, tokenPosition, tokenCount.toLong(),
            totalAgreedPrice.toLong(), signerHandle(), wantWaitResult,
        )
    }
}

/** The body of `PlatformWalletManager.shieldedTokenMintToPoolFromIdentity` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedTokenMintToPoolFromIdentity(
    managerHandle: Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    publicNote: String?,
    shieldedAccount: Int,
    wantWaitResult: Boolean,
    native: ShieldedTokenPoolWritesNative,
): String? {
    require(shieldedAccount >= 0) { "shieldedAccount must be non-negative, got $shieldedAccount" }
    requireShieldedTokenIds(walletId, identityId, contractId)
    requireShieldedTokenPosition(tokenPosition)
    return mapNativeErrors {
        native.mintToPoolFromIdentity(
            managerHandle, walletId, shieldedAccount, identityId, contractId, tokenPosition, amount.toLong(),
            publicNote, signerHandle(), wantWaitResult,
        )
    }
}
