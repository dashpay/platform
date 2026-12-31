package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.FundingNative
import org.dashfoundation.dashsdk.ffi.ShieldP2pqkhNative
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.IdentityPubkeyCodec

// The bodies the shielded spends and shields with an evidence form share with their plain form:
// the shielded transfer (with and without a plan), the unshield, the withdrawal, the identity
// top-up from the pool and the tip (without a plan), the shield from an identity, the identity
// create from the pool and the shield from Platform addresses within a fee limit. Each is the plain
// form's call; the plain form asks for no evidence, its `...WithWaitResult` twin for it. They run
// inside the teardown gate their caller opens, so the checks, the native call and the reading of
// the result keep the order they had: a manager's handles are read after the arguments were
// checked.

/**
 * What a pool spend whose plan form hands out no evidence runs: Rust's own note selection,
 * asking for the evidence or not, or the [plan] the user confirmed. Only the selected spend can
 * ask for the evidence: the plan forms' evidence functions wait on the bridging rule, so a plan
 * spend has no flag to ignore.
 */
internal sealed interface PoolSpend {
    /** Rust selects the notes. */
    class Selected(val wantWaitResult: Boolean) : PoolSpend

    /** The spend runs exactly [plan] and asks for no evidence. */
    class Planned(val plan: ShieldedSpendPlan) : PoolSpend
}

/**
 * The fee limit of a shield from Platform addresses, and where its evidence goes. Only the shield
 * within a fee limit can ask for the evidence: the one without a limit calls the plain C form,
 * whose evidence form waits on the bridging rule.
 */
internal sealed interface ShieldFeeLimit {
    /** No limit. */
    data object None : ShieldFeeLimit

    /** At most [credits] for the fee. */
    class Credits(val credits: Long, val wantWaitResult: Boolean) : ShieldFeeLimit
}

/**
 * The JNI calls of the shielded writes that hand out the evidence of their waits, one seam so
 * unit tests can stand in for the native library, which JVM tests never load. Production uses
 * [Jni]. A write that returns nothing takes `wantWaitResult` and returns the text; one that
 * returns a value takes `waitResultOut`, null for none or a one-element array that receives the
 * text (`rs-unified-sdk-jni/src/wait_result.rs`). The plan forms whose evidence form waits on
 * the bridging rule take neither.
 */
@Suppress("LongParameterList", "TooManyFunctions")
internal interface ShieldedWritesNative {
    fun transfer(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, recipientRaw43: ByteArray,
        amount: Long, memoText: String?, wantWaitResult: Boolean,
    ): String?

    fun transferWithPlan(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, recipientRaw43: ByteArray,
        amount: Long, memoText: String?, planDigest: ByteArray, wantWaitResult: Boolean,
    ): String?

    fun unshield(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toPlatformAddress: String,
        amount: Long, wantWaitResult: Boolean,
    ): String?

    fun unshieldWithPlan(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toPlatformAddress: String,
        amount: Long, planDigest: ByteArray,
    )

    fun identityTopUpFromPool(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
        amount: Long, wantWaitResult: Boolean,
    ): String?

    fun identityTopUpFromPoolWithPlan(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
        amount: Long, planDigest: ByteArray,
    )

    fun withdraw(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toCoreAddress: String,
        amount: Long, coreFeePerByte: Int, wantWaitResult: Boolean,
    ): String?

    fun withdrawWithPlan(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toCoreAddress: String,
        amount: Long, coreFeePerByte: Int, planDigest: ByteArray,
    )

    fun sendTip(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, sourceIdentityId: ByteArray?,
        sourceAccount: Int, username: String, expectedIdentityId: ByteArray, expectedAddress: ByteArray,
        contactIdentityId: ByteArray?, amount: Long, memoText: String?, wantWaitResult: Boolean,
    ): String?

    fun sendTipWithPlan(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, sourceIdentityId: ByteArray?,
        sourceAccount: Int, username: String, expectedIdentityId: ByteArray, expectedAddress: ByteArray,
        contactIdentityId: ByteArray?, amount: Long, memoText: String?, planDigest: ByteArray,
    )

    fun shieldFromIdentity(
        managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray, amount: Long,
        signerIdentityHandle: Long, waitResultOut: Array<String?>?,
    ): Long

    fun identityCreateFromPool(
        managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityIndex: Int,
        pubkeysBlob: ByteArray, denomination: Long, fallbackAddress: ByteArray, signerAddressHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    fun shieldWithP2pqkh(
        managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, paymentAccount: Int, amount: Long,
        hasMaxFeeCredits: Boolean, maxFeeCredits: Long, signerHandle: Long, resolverHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** [FundingNative]'s and [ShieldP2pqkhNative]'s exports. */
    object Jni : ShieldedWritesNative {
        override fun transfer(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, recipientRaw43: ByteArray,
            amount: Long, memoText: String?, wantWaitResult: Boolean,
        ): String? = FundingNative.shieldedTransfer(
            managerHandle, walletId, resolverHandle, account, recipientRaw43, amount, memoText, wantWaitResult,
        )

        override fun transferWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, recipientRaw43: ByteArray,
            amount: Long, memoText: String?, planDigest: ByteArray, wantWaitResult: Boolean,
        ): String? = FundingNative.shieldedTransferWithPlan(
            managerHandle, walletId, resolverHandle, account, recipientRaw43, amount, memoText, planDigest,
            wantWaitResult,
        )

        override fun unshield(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toPlatformAddress: String,
            amount: Long, wantWaitResult: Boolean,
        ): String? = FundingNative.shieldedUnshield(
            managerHandle, walletId, resolverHandle, account, toPlatformAddress, amount, wantWaitResult,
        )

        override fun unshieldWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toPlatformAddress: String,
            amount: Long, planDigest: ByteArray,
        ) = FundingNative.shieldedUnshieldWithPlan(
            managerHandle, walletId, resolverHandle, account, toPlatformAddress, amount, planDigest,
        )

        override fun identityTopUpFromPool(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            amount: Long, wantWaitResult: Boolean,
        ): String? = FundingNative.shieldedIdentityTopUpFromPool(
            managerHandle, walletId, resolverHandle, account, identityId, amount, wantWaitResult,
        )

        override fun identityTopUpFromPoolWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            amount: Long, planDigest: ByteArray,
        ) = FundingNative.shieldedIdentityTopUpFromPoolWithPlan(
            managerHandle, walletId, resolverHandle, account, identityId, amount, planDigest,
        )

        override fun withdraw(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toCoreAddress: String,
            amount: Long, coreFeePerByte: Int, wantWaitResult: Boolean,
        ): String? = FundingNative.shieldedWithdraw(
            managerHandle, walletId, resolverHandle, account, toCoreAddress, amount, coreFeePerByte, wantWaitResult,
        )

        override fun withdrawWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toCoreAddress: String,
            amount: Long, coreFeePerByte: Int, planDigest: ByteArray,
        ) = FundingNative.shieldedWithdrawWithPlan(
            managerHandle, walletId, resolverHandle, account, toCoreAddress, amount, coreFeePerByte, planDigest,
        )

        override fun sendTip(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, sourceIdentityId: ByteArray?,
            sourceAccount: Int, username: String, expectedIdentityId: ByteArray, expectedAddress: ByteArray,
            contactIdentityId: ByteArray?, amount: Long, memoText: String?, wantWaitResult: Boolean,
        ): String? = FundingNative.sendShieldedTip(
            managerHandle, walletId, resolverHandle, sourceIdentityId, sourceAccount, username, expectedIdentityId,
            expectedAddress, contactIdentityId, amount, memoText, wantWaitResult,
        )

        override fun sendTipWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, sourceIdentityId: ByteArray?,
            sourceAccount: Int, username: String, expectedIdentityId: ByteArray, expectedAddress: ByteArray,
            contactIdentityId: ByteArray?, amount: Long, memoText: String?, planDigest: ByteArray,
        ) = FundingNative.sendShieldedTipWithPlan(
            managerHandle, walletId, resolverHandle, sourceIdentityId, sourceAccount, username, expectedIdentityId,
            expectedAddress, contactIdentityId, amount, memoText, planDigest,
        )

        override fun shieldFromIdentity(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray, amount: Long,
            signerIdentityHandle: Long, waitResultOut: Array<String?>?,
        ): Long = FundingNative.shieldedShieldFromIdentity(
            managerHandle, walletId, shieldedAccount, identityId, amount, signerIdentityHandle, waitResultOut,
        )

        override fun identityCreateFromPool(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityIndex: Int,
            pubkeysBlob: ByteArray, denomination: Long, fallbackAddress: ByteArray, signerAddressHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray = FundingNative.shieldedIdentityCreateFromPool(
            managerHandle, walletId, resolverHandle, account, identityIndex, pubkeysBlob, denomination,
            fallbackAddress, signerAddressHandle, waitResultOut,
        )

        override fun shieldWithP2pqkh(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, paymentAccount: Int, amount: Long,
            hasMaxFeeCredits: Boolean, maxFeeCredits: Long, signerHandle: Long, resolverHandle: Long,
            wantWaitResult: Boolean,
        ): String? = ShieldP2pqkhNative.shield(
            managerHandle, walletId, shieldedAccount, paymentAccount, amount, hasMaxFeeCredits, maxFeeCredits,
            signerHandle, resolverHandle, wantWaitResult,
        )
    }
}

/**
 * The sign check of a spend's [amount] before the native call. The plain spends also refuse
 * zero, as they always have; a plan spend leaves zero to Rust, which refuses it with its own
 * amount check.
 */
private fun requireSpendAmount(amount: Long, planned: Boolean) {
    if (planned) {
        require(amount >= 0) { "amount must be non-negative, got $amount" }
    } else {
        require(amount > 0) { "amount must be positive, got $amount" }
    }
}

/**
 * The body of `PlatformWalletManager.shieldedTransfer`, both forms, and their twins. Both forms
 * hand out the evidence: the text when [wantWaitResult] is set and the wallet wrote it.
 */
@Suppress("LongParameterList")
internal fun sendShieldedTransfer(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    recipientRaw43: ByteArray,
    amount: Long,
    account: Int,
    memo: String?,
    plan: ShieldedSpendPlan?,
    wantWaitResult: Boolean,
    native: ShieldedWritesNative,
): String? {
    requireSpendAmount(amount, planned = plan != null)
    require(account >= 0) { "account must be non-negative, got $account" }
    require(recipientRaw43.size == 43) {
        "recipientRaw43 must be exactly 43 bytes, got ${recipientRaw43.size}"
    }
    val memoText = memo?.takeIf { it.isNotEmpty() }
    return mapNativeErrors {
        if (plan == null) {
            native.transfer(
                managerHandle, walletId, resolverHandle(), account, recipientRaw43, amount, memoText, wantWaitResult,
            )
        } else {
            native.transferWithPlan(
                managerHandle, walletId, resolverHandle(), account, recipientRaw43, amount, memoText,
                plan.nativeDigest, wantWaitResult,
            )
        }
    }
}

/** The body of `PlatformWalletManager.shieldedUnshield`, both forms, and the twin without a plan. */
@Suppress("LongParameterList")
internal fun sendShieldedUnshield(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    toPlatformAddress: String,
    amount: Long,
    account: Int,
    spend: PoolSpend,
    native: ShieldedWritesNative,
): String? {
    requireSpendAmount(amount, planned = spend is PoolSpend.Planned)
    require(account >= 0) { "account must be non-negative, got $account" }
    require(toPlatformAddress.isNotBlank()) { "toPlatformAddress is empty" }
    return mapNativeErrors {
        when (spend) {
            is PoolSpend.Selected -> native.unshield(
                managerHandle, walletId, resolverHandle(), account, toPlatformAddress, amount, spend.wantWaitResult,
            )
            is PoolSpend.Planned -> {
                native.unshieldWithPlan(
                    managerHandle, walletId, resolverHandle(), account, toPlatformAddress, amount,
                    spend.plan.nativeDigest,
                )
                null
            }
        }
    }
}

/**
 * The body of `PlatformWalletManager.shieldedIdentityTopUpFromPool`, both forms, and the twin
 * without a plan.
 */
@Suppress("LongParameterList")
internal fun sendShieldedIdentityTopUpFromPool(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    identityId: ByteArray,
    amount: Long,
    account: Int,
    spend: PoolSpend,
    native: ShieldedWritesNative,
): String? {
    requireSpendAmount(amount, planned = spend is PoolSpend.Planned)
    require(account >= 0) { "account must be non-negative, got $account" }
    require(identityId.size == 32) {
        "identityId must be exactly 32 bytes, got ${identityId.size}"
    }
    return mapNativeErrors {
        when (spend) {
            is PoolSpend.Selected -> native.identityTopUpFromPool(
                managerHandle, walletId, resolverHandle(), account, identityId, amount, spend.wantWaitResult,
            )
            is PoolSpend.Planned -> {
                native.identityTopUpFromPoolWithPlan(
                    managerHandle, walletId, resolverHandle(), account, identityId, amount, spend.plan.nativeDigest,
                )
                null
            }
        }
    }
}

/** The body of `PlatformWalletManager.shieldedWithdraw`, both forms, and the twin without a plan. */
@Suppress("LongParameterList")
internal fun sendShieldedWithdraw(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    toCoreAddress: String,
    amount: Long,
    coreFeePerByte: Int,
    account: Int,
    spend: PoolSpend,
    native: ShieldedWritesNative,
): String? {
    requireSpendAmount(amount, planned = spend is PoolSpend.Planned)
    require(account >= 0) { "account must be non-negative, got $account" }
    // Zero is Rust's to refuse on the plan call, as the amount is.
    if (spend is PoolSpend.Planned) {
        require(coreFeePerByte >= 0) {
            "coreFeePerByte must be non-negative, got $coreFeePerByte"
        }
    } else {
        require(coreFeePerByte > 0) { "coreFeePerByte must be positive, got $coreFeePerByte" }
    }
    require(toCoreAddress.isNotBlank()) { "toCoreAddress is empty" }
    return mapNativeErrors {
        when (spend) {
            is PoolSpend.Selected -> native.withdraw(
                managerHandle, walletId, resolverHandle(), account, toCoreAddress, amount, coreFeePerByte,
                spend.wantWaitResult,
            )
            is PoolSpend.Planned -> {
                native.withdrawWithPlan(
                    managerHandle, walletId, resolverHandle(), account, toCoreAddress, amount, coreFeePerByte,
                    spend.plan.nativeDigest,
                )
                null
            }
        }
    }
}

/** The body of `PlatformWalletManager.sendShieldedTip`, both forms, and the twin without a plan. */
@Suppress("LongParameterList")
internal fun sendShieldedTipPayment(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    source: ShieldedTipSource,
    username: String,
    expectedRecipient: ShieldedTipRecipient,
    amount: Long,
    memo: String?,
    contactIdentityId: ByteArray?,
    spend: PoolSpend,
    native: ShieldedWritesNative,
): String? {
    val (sourceIdentityId, sourceAccount) = source.nativeArguments()
    return mapNativeErrors {
        when (spend) {
            is PoolSpend.Selected -> native.sendTip(
                managerHandle, walletId, resolverHandle(), sourceIdentityId, sourceAccount, username,
                expectedRecipient.identityId, expectedRecipient.address, contactIdentityId, amount, memo,
                spend.wantWaitResult,
            )
            is PoolSpend.Planned -> {
                native.sendTipWithPlan(
                    managerHandle, walletId, resolverHandle(), sourceIdentityId, sourceAccount, username,
                    expectedRecipient.identityId, expectedRecipient.address, contactIdentityId, amount, memo,
                    spend.plan.nativeDigest,
                )
                null
            }
        }
    }
}

/** The body of `PlatformWalletManager.shieldedShieldFromIdentity` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldFromIdentity(
    managerHandle: Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    identityId: ByteArray,
    amount: Long,
    shieldedAccount: Int,
    waitResultOut: Array<String?>?,
    native: ShieldedWritesNative,
): Long {
    require(identityId.size == 32) {
        "identityId must be exactly 32 bytes, got ${identityId.size}"
    }
    require(amount > 0) { "amount must be positive, got $amount" }
    require(shieldedAccount >= 0) {
        "shieldedAccount must be non-negative, got $shieldedAccount"
    }
    return mapNativeErrors {
        native.shieldFromIdentity(
            managerHandle, walletId, shieldedAccount, identityId, amount, signerHandle(), waitResultOut,
        )
    }
}

/**
 * The body of `PlatformWalletManager.shieldedIdentityCreateFromPool` and its twin: the new
 * identity's id, or the unconfirmed create's error, as `decodeShieldedCreatePayload` reads them.
 */
@Suppress("LongParameterList")
internal fun sendShieldedIdentityCreateFromPool(
    managerHandle: Long,
    resolverHandle: () -> Long,
    signerHandle: () -> Long,
    walletId: ByteArray,
    identityIndex: Int,
    keys: List<IdentityPubkey>,
    denomination: Long,
    fallbackAddress: ByteArray,
    account: Int,
    waitResultOut: Array<String?>?,
    native: ShieldedWritesNative,
): ByteArray {
    require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
    require(denomination > 0) { "denomination must be positive, got $denomination" }
    require(keys.isNotEmpty()) { "keys must not be empty" }
    val packed = mapNativeErrors {
        native.identityCreateFromPool(
            managerHandle,
            walletId,
            resolverHandle(),
            account,
            identityIndex,
            IdentityPubkeyCodec.encode(keys),
            denomination,
            fallbackAddress,
            signerHandle(),
            waitResultOut,
        )
    }
    // The identity create already went through: a payload Kotlin cannot
    // read carries Rust's handback class.
    return readingPaidOutput("the shielded identity create result") {
        decodeShieldedCreatePayload(packed)
    }
}

/** The body of `PlatformWalletManager.shieldedShieldWithP2pqkh` and its twin within a fee limit. */
@Suppress("LongParameterList")
internal fun sendShieldWithP2pqkh(
    managerHandle: Long,
    signerHandle: () -> Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    amount: Long,
    shieldedAccount: Int,
    paymentAccount: Int,
    feeLimit: ShieldFeeLimit,
    native: ShieldedWritesNative,
): String? = mapNativeErrors {
    native.shieldWithP2pqkh(
        managerHandle,
        walletId,
        shieldedAccount,
        paymentAccount,
        amount,
        feeLimit is ShieldFeeLimit.Credits,
        (feeLimit as? ShieldFeeLimit.Credits)?.credits ?: 0L,
        signerHandle(),
        resolverHandle(),
        (feeLimit as? ShieldFeeLimit.Credits)?.wantWaitResult ?: false,
    )
}
