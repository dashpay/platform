package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteResult
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.ContractModerationNative
import org.dashfoundation.dashsdk.moderation.ClaimedContractFees
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimEligibility
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractModerationJson

// Contract fee claims (protocol version 14). Claiming a contract's fee pot and asking who
// may claim it are platform wallet operations (`platform_wallet_contract_fee_claim` and
// `platform_wallet_contract_fee_claim_eligibility`). rs-sdk, the wallet and Platform decide
// everything: the signing key, who may claim which pot, whether the pot was already paid out
// this epoch and how it is split. These wrappers marshal the arguments in and the JSON out.
// Port of `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWalletContractFeeClaims.swift`,
// kept in its own file as there.

/**
 * Which of this wallet's identities may claim which fee pot of [contractId] (32 bytes).
 *
 * Rust reads the contract and, when it declares elected moderation, the team of its seated
 * charter: the owner pot is the contract owner's, the moderators pot the seated team's (its
 * leader and active members) or, without one, the team the contract's declaration names. A
 * host offers a claim only to the identities this names; Platform still checks the claim when
 * it is sent. It names recipients, not keys: a named identity whose signer holds no CRITICAL
 * authentication key without contract bounds is still named, and [claimContractFees] throws
 * for it at claim time.
 *
 * Port of Swift's `ManagedPlatformWallet.contractFeeClaimEligibility(contractId:)`.
 *
 * @throws IllegalArgumentException for an id that is not 32 bytes.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError when Platform holds no such
 *   contract, or for a failed read.
 */
suspend fun ManagedPlatformWallet.contractFeeClaimEligibility(contractId: ByteArray): ContractFeeClaimEligibility {
    require(contractId.size == 32) { "contractId must be exactly 32 bytes, got ${contractId.size}" }
    val walletHandle = handle
    return gate.op {
        val json = mapNativeErrors { ContractModerationNative.feeClaimEligibility(walletHandle, contractId) }
        ContractModerationJson.feeClaimEligibility(json)
    }
}

/**
 * Pay out [pot] of [contractId], signed by [claimantIdentityId], an identity this wallet
 * holds, and return the claim as its proof shows it: the pot as the claim left it and the
 * balances it paid.
 *
 * rs-sdk signs with the claimant's first CRITICAL authentication key without contract bounds
 * that [signerHandle] holds, fetches the contract again for the proof check, broadcasts and
 * waits for the proved pot and balances; the wallet keeps the balance of each of its
 * identities the proof shows, so they reach the persister like any proved balance. The proof
 * of a moderators pot claim by a member of an elected contract's seated team shows the
 * claimant's balance alone.
 *
 * A claim the network confirmed is returned even if the caller was cancelled while the native
 * call ran ([opReturningCompletedResult]); a result Kotlin cannot read carries Rust's handback
 * class, as the claim already went through.
 *
 * Port of Swift's `ManagedPlatformWallet.claimContractFees(claimantIdentityId:contractId:pot:signer:)`.
 *
 * @param signerHandle a native `SignerHandle` (the wallet manager's identity signer); the
 *   caller keeps it alive through the call.
 * @throws IllegalArgumentException for an id that is not 32 bytes.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError when this wallet holds no such
 *   signing identity, the signer holds no CRITICAL authentication key of the claimant, or
 *   Platform refuses the claim (with its consensus code: a claimant that is not a recipient of
 *   the pot, a pot already paid out this epoch, one too small to pay everyone a credit).
 */
suspend fun ManagedPlatformWallet.claimContractFees(
    claimantIdentityId: ByteArray,
    contractId: ByteArray,
    pot: ContractFeePot,
    signerHandle: Long,
): ClaimedContractFees = gate.opReturningCompletedResult {
    sendFeeClaim(handle, claimantIdentityId, contractId, pot, signerHandle, null, FeeClaimNativeCall.Jni)
}

/**
 * [claimContractFees] with the evidence of its waits beside the claim: the same call, refusing,
 * failing and succeeding exactly as it does. Its one step is
 * [WriteStep.ContractFeeClaim][org.dashfoundation.dashsdk.batch.WriteStep.ContractFeeClaim].
 * Port of Swift's `ManagedPlatformWallet.claimContractFeesWithWaitResult`.
 *
 * A returned result means the claim succeeded. A thrown error is the plain form's, and does not
 * by itself mean that nothing was sent: read its payment class
 * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) and resolve the
 * wallet's pending operation ([pendingOperations]) before claiming again. An evidence with no
 * steps means this call holds no result of a wait; it never means that nothing was sent, and the
 * claim's value, not its evidence, decides whether to try again. A claim the network confirmed is
 * returned even if the caller was cancelled while the native call ran.
 */
suspend fun ManagedPlatformWallet.claimContractFeesWithWaitResult(
    claimantIdentityId: ByteArray,
    contractId: ByteArray,
    pot: ContractFeePot,
    signerHandle: Long,
): WalletWriteResult<ClaimedContractFees> = gate.opReturningCompletedResult {
    feeClaimWithEvidence(handle, claimantIdentityId, contractId, pot, signerHandle, FeeClaimNativeCall.Jni)
}

/** The JNI call behind [claimContractFees], a seam for the JVM tests. */
internal fun interface FeeClaimNativeCall {
    fun call(
        walletHandle: Long,
        claimantIdentityId: ByteArray,
        contractId: ByteArray,
        pot: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    companion object {
        /** [ContractModerationNative.feeClaim]. */
        val Jni = FeeClaimNativeCall(ContractModerationNative::feeClaim)
    }
}

/** The fee claim with the evidence [native] hands back. */
internal fun feeClaimWithEvidence(
    walletHandle: Long,
    claimantIdentityId: ByteArray,
    contractId: ByteArray,
    pot: ContractFeePot,
    signerHandle: Long,
    native: FeeClaimNativeCall,
): WalletWriteResult<ClaimedContractFees> {
    val out = waitResultSlot()
    val claimed = sendFeeClaim(walletHandle, claimantIdentityId, contractId, pot, signerHandle, out, native)
    return walletWriteResult(out) { claimed }
}

/** The body [claimContractFees] and its twin share. */
internal fun sendFeeClaim(
    walletHandle: Long,
    claimantIdentityId: ByteArray,
    contractId: ByteArray,
    pot: ContractFeePot,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: FeeClaimNativeCall,
): ClaimedContractFees {
    require(claimantIdentityId.size == 32) {
        "claimantIdentityId must be exactly 32 bytes, got ${claimantIdentityId.size}"
    }
    require(contractId.size == 32) { "contractId must be exactly 32 bytes, got ${contractId.size}" }
    require(signerHandle != 0L) { "signerHandle must not be 0" }
    val json = mapNativeErrors {
        native.call(walletHandle, claimantIdentityId, contractId, pot.ffiTag, signerHandle, waitResultOut)
    }
    return readingPaidOutput("the contract fee claim") { ContractModerationJson.claimedFees(json) }
}
