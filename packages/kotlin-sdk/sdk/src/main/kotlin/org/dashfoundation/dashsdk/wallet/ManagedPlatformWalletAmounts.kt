package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.PlatformAddressAmountsNative
import org.json.JSONObject

// The Platform address calls of a requested amount: the wallet's total
// credits, the preflight of a withdrawal of an amount and that withdrawal.
// Port of `totalCredits()`, `preflightWithdrawal(accountIndex:amountCredits:coreFeePerByte:)`
// and `withdraw(accountIndex:coreAddress:amountCredits:coreFeePerByte:signer:)` in
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformAddressWallet.swift`.
// Which addresses pay, the fee and the range of amounts are
// `platform-wallet`'s; these functions copy values.

/**
 * The preflight of a withdrawal of a requested amount
 * ([preflightWithdrawal] with `amountCredits`). Port of the fields Swift's
 * `WithdrawalPreflight` carries for the amount preflight.
 */
data class WithdrawalAmountPreflight(
    /** The account can withdraw exactly the requested amount. */
    val canWithdraw: Boolean,
    /** The credits that leave Platform: the requested amount; 0 unless [canWithdraw]. */
    val amount: Long,
    /** The transition fee, paid on top of [amount]; 0 unless [canWithdraw]. */
    val estimatedFee: Long,
    /** How many addresses the withdrawal draws from; 0 unless [canWithdraw]. */
    val inputCount: Long,
    /** The smallest amount a withdrawal may carry at the chosen Core fee rate, or null when Rust could not work it out. */
    val minWithdrawable: Long?,
    /** The largest amount the account can withdraw in one transition, or null when Rust could not work it out. Never 0. */
    val maxWithdrawable: Long?,
    /** Rust's reason when the amount can not be withdrawn; null otherwise. */
    val reason: String?,
) {
    internal companion object {
        fun decode(json: String): WithdrawalAmountPreflight {
            val value = JSONObject(json)
            return WithdrawalAmountPreflight(
                canWithdraw = value.getBoolean("canWithdraw"),
                amount = value.getLong("amount"),
                estimatedFee = value.getLong("estimatedFee"),
                inputCount = value.getLong("inputCount"),
                minWithdrawable = if (value.isNull("minWithdrawable")) null else value.getLong("minWithdrawable"),
                maxWithdrawable = if (value.isNull("maxWithdrawable")) null else value.getLong("maxWithdrawable"),
                reason = if (value.isNull("reason")) null else value.getString("reason"),
            )
        }
    }
}

/**
 * The wallet's Platform credits across all its addresses, its P2PQKH ones
 * included, as the last Platform address sync left them. Port of Swift's
 * `ManagedPlatformAddressWallet.totalCredits()`. A P2PQKH address no proof
 * has spoken for yet adds nothing.
 */
suspend fun ManagedPlatformWallet.totalCredits(): Long = gate.op {
    mapNativeErrors { PlatformAddressAmountsNative.totalCredits(handle) }
}

/**
 * Preflight a withdrawal of exactly [amountCredits] from a
 * platform-payment account, without signing, broadcasting or consuming a
 * Core address. Port of Swift's
 * `preflightWithdrawal(accountIndex:amountCredits:coreFeePerByte:)`.
 *
 * Rust plans it with the planner [withdrawCredits] (the amount overload)
 * runs: it reads the account's on-chain balances (one proof query), takes
 * addresses largest first until they cover the amount and the transition
 * fee, and pays the fee from what stays on the largest one. An amount
 * outside what the account can withdraw is a result with `canWithdraw ==
 * false`, a [WithdrawalAmountPreflight.reason] and the range Rust computed;
 * only a structural failure throws. [coreFeePerByte] must be the rate the
 * withdrawal submits, and has no default for that reason.
 */
suspend fun ManagedPlatformWallet.preflightWithdrawal(
    accountIndex: Int = 0,
    amountCredits: Long,
    coreFeePerByte: Int,
): WithdrawalAmountPreflight = gate.op {
    val json = mapNativeErrors {
        PlatformAddressAmountsNative.preflightWithdrawalAmount(handle, accountIndex, amountCredits, coreFeePerByte)
    }
    WithdrawalAmountPreflight.decode(json)
}

/**
 * Withdraw exactly [amountCredits] from a platform-payment account to the
 * Core address [coreAddress], with Rust choosing the input addresses. Port
 * of Swift's `withdraw(accountIndex:coreAddress:amountCredits:coreFeePerByte:signer:)`.
 *
 * [amountCredits] is what leaves Platform; from protocol version 14 the
 * Core fee at [coreFeePerByte] comes out of it. An amount the account can
 * not meet throws
 * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.WithdrawalAmountOutOfRange]
 * before anything is signed. Preflight with [preflightWithdrawal] (the
 * amount overload), at the same rate, to show the fee and the range first.
 * Returns the updated balances.
 *
 * Cancellation: if the caller is cancelled after the native call completed,
 * the updated balances are still returned (see [opReturningCompletedResult]).
 *
 * @param signerHandle the platform-address per-input `SignerHandle`
 *   (`PlatformWalletManager.signerHandle`).
 */
suspend fun ManagedPlatformWallet.withdrawCredits(
    coreAddress: String,
    amountCredits: Long,
    coreFeePerByte: Int,
    signerHandle: Long,
    accountIndex: Int = 0,
): List<ManagedPlatformWallet.UpdatedBalance> = gate.opReturningCompletedResult {
    val blob = mapNativeErrors {
        PlatformAddressAmountsNative.withdrawAmount(
            handle,
            accountIndex,
            amountCredits,
            coreAddress,
            coreFeePerByte,
            signerHandle,
        )
    }
    readingPaidOutput("the address changeset") { decodeChangesetRows(blob) }
}
