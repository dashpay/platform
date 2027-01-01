package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.walletWriteResult
import org.dashfoundation.dashsdk.errors.readingPaidOutput

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.persistence.base58Encode
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult

/**
 * Token state-transition surface — the Android analog of the Swift
 * `ManagedPlatformWallet` token actions
 * (`packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/Tokens/TokenActions.swift`).
 *
 * Each of the 12 actions maps 1:1 onto a `platform_wallet_token_*` FFI entry
 * point (via [org.dashfoundation.dashsdk.ffi.TokensNative]). They are `suspend` on [Dispatchers.IO] because
 * the native call blocks a worker thread while Rust broadcasts the state
 * transition and verifies the response proof on its own runtime.
 *
 * All actions require:
 * - [walletHandle]: a live `PlatformWallet` handle from
 *   `WalletManagerNative.getWallet` (the wallet that owns the acting identity).
 * - [signerHandle]: a native `SignerHandle` from `SignerNative.createSigner`.
 * - [signingKeyId]: the identity public key id to sign with.
 *
 * Group-gatable actions (mint, burn, freeze, unfreeze, destroyFrozenFunds,
 * pause, resume, setPrice, updateConfig) take a [GroupAction] describing
 * single-signer / propose / co-sign authorization; purchase, transfer and
 * claim are always single-signer.
 *
 * Return values are the raw JSON strings the FFI produces (balances maps for
 * mint/burn/transfer); the caller decodes them, mirroring how the Swift
 * wrappers hand JSON up to their callers.
 *
 * Amount, price, cost, and max-supply inputs are [ULong] because Platform
 * defines them as `u64`. The SDK is unreleased, so no signed-`Long`
 * compatibility overloads are provided; internally the existing JNI
 * declarations remain `Long` and carry the same 64 raw bits.
 *
 * Every write has a `...WithWaitResult` twin, as Swift's `ManagedPlatformWallet` has (port of
 * `PlatformWallet/Tokens/TokenActions.swift`): the same call, refusing, failing and succeeding
 * exactly as the plain form does, that also hands back the evidence of its waits beside the
 * value ([WalletWriteResult]), or alone for a write that returns nothing
 * ([WalletWriteEvidenceResult]). The plain form asks for none and reads none.
 *
 * - A returned result means the write succeeded. A thrown error is the plain form's, and does
 *   not by itself mean that nothing was sent: read its payment class
 *   ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 *   [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) and resolve the
 *   wallet's pending operation
 *   ([pendingOperations][org.dashfoundation.dashsdk.wallet.pendingOperations]) before running the
 *   write again.
 * - An evidence with no steps means this call holds no result of a wait. It never means that
 *   nothing was sent: the write's value, not its evidence, decides whether to try again.
 *
 * The native call cannot observe cancellation, so a write can complete after its caller was
 * cancelled. Every write, plain form and twin alike, then still returns its result to the
 * immediate caller
 * ([opReturningCompletedResult][org.dashfoundation.dashsdk.wallet.opReturningCompletedResult]);
 * the calling coroutine stays cancelled, so record the result before suspending again.
 */
class Tokens internal constructor(
    // Internal, with [gate], for the calls kept in their own files
    // (`TokenHistory.kt`, `TokenPriceTiers.kt`, `TokenConfigChanges.kt`).
    internal val walletHandle: Long,
    internal val gate: org.dashfoundation.dashsdk.wallet.TeardownGate? = null,
    /** The JNI calls of the token writes; tests replace it. */
    internal val native: TokenWritesNative = TokenWritesNative.Jni,
) {

    /**
     * Java-facing token actions whose numeric parameters are [java.math.BigInteger].
     * Kotlin callers should use the idiomatic [ULong] methods directly.
     */
    fun javaAmounts(): JavaTokenActions = JavaTokenActions(this)

    /**
     * Mint [amount]; [issuedToIdentityId] null mints to [identityId].
     * Returns the post-mint balances JSON (keyed by the recipient), or null.
     */
    suspend fun mint(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        issuedToIdentityId: ByteArray? = null,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): String? = gate.opReturningCompletedResult {
        sendMint(identityId, tokenContractId, tokenPosition, amount, issuedToIdentityId, publicNote, groupAction, signingKeyId, signerHandle, null)
    }

    /**
     * [mint] with the evidence of its waits beside the balances: the same call, refusing, failing
     * and succeeding exactly as it does. Its one step is
     * [WriteStep.TokenMint][org.dashfoundation.dashsdk.batch.WriteStep.TokenMint]. Port of Swift's
     * `ManagedPlatformWallet.tokenMintWithWaitResult`. See [Tokens] for what a returned result, a
     * thrown error and an evidence with no steps mean.
     */
    suspend fun mintWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        issuedToIdentityId: ByteArray? = null,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteResult<String?> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balances = sendMint(
            identityId, tokenContractId, tokenPosition, amount, issuedToIdentityId, publicNote, groupAction,
            signingKeyId, signerHandle, out,
        )
        walletWriteResult(out) { balances }
    }

    private fun sendMint(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        issuedToIdentityId: ByteArray?,
        publicNote: String?,
        groupAction: GroupAction,
        signingKeyId: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String? {
        validateSelectors(tokenPosition, signingKeyId)
        require(amount > 0u) { "amount must be positive, got $amount" }
        val g = groupAction.flatten()
        return mapNativeErrors {
            native.mint(
                walletHandle, identityId, tokenContractId, tokenPosition,
                issuedToIdentityId, amount.toNativeLongBits(), publicNote,
                g.kind, g.position, g.actionId, g.actionIsProposer,
                signingKeyId, signerHandle, waitResultOut,
            )
        }
    }

    /** Burn [amount] from [identityId]. Returns the post-burn balances JSON, or null. */
    suspend fun burn(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): String? = gate.opReturningCompletedResult {
        sendBurn(identityId, tokenContractId, tokenPosition, amount, publicNote, groupAction, signingKeyId, signerHandle, null)
    }

    /**
     * [burn] with the evidence of its waits beside the balances, as [mintWithWaitResult]. Its one
     * step is [WriteStep.TokenBurn][org.dashfoundation.dashsdk.batch.WriteStep.TokenBurn]. Port of
     * Swift's `ManagedPlatformWallet.tokenBurnWithWaitResult`.
     */
    suspend fun burnWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteResult<String?> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balances = sendBurn(
            identityId, tokenContractId, tokenPosition, amount, publicNote, groupAction, signingKeyId, signerHandle, out,
        )
        walletWriteResult(out) { balances }
    }

    private fun sendBurn(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        publicNote: String?,
        groupAction: GroupAction,
        signingKeyId: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String? {
        validateSelectors(tokenPosition, signingKeyId)
        require(amount > 0u) { "amount must be positive, got $amount" }
        val g = groupAction.flatten()
        return mapNativeErrors {
            native.burn(
                walletHandle, identityId, tokenContractId, tokenPosition,
                amount.toNativeLongBits(), publicNote,
                g.kind, g.position, g.actionId, g.actionIsProposer,
                signingKeyId, signerHandle, waitResultOut,
            )
        }
    }

    /** Transfer [amount] to [recipientId]. Returns the post-transfer balances JSON, or null. */
    suspend fun transfer(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        recipientId: ByteArray,
        amount: ULong,
        publicNote: String? = null,
        signingKeyId: Int,
        signerHandle: Long,
    ): String? = gate.opReturningCompletedResult {
        sendTransfer(identityId, tokenContractId, tokenPosition, recipientId, amount, publicNote, signingKeyId, signerHandle, null)
    }

    /**
     * [transfer] with the evidence of its waits beside the balances, as [mintWithWaitResult]. Its
     * one step is [WriteStep.TokenTransfer][org.dashfoundation.dashsdk.batch.WriteStep.TokenTransfer].
     * Port of Swift's `ManagedPlatformWallet.tokenTransferWithWaitResult`.
     */
    suspend fun transferWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        recipientId: ByteArray,
        amount: ULong,
        publicNote: String? = null,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteResult<String?> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balances = sendTransfer(
            identityId, tokenContractId, tokenPosition, recipientId, amount, publicNote, signingKeyId, signerHandle, out,
        )
        walletWriteResult(out) { balances }
    }

    private fun sendTransfer(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        recipientId: ByteArray,
        amount: ULong,
        publicNote: String?,
        signingKeyId: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String? {
        validateSelectors(tokenPosition, signingKeyId)
        require(amount > 0u) { "amount must be positive, got $amount" }
        return mapNativeErrors {
            native.transfer(
                walletHandle, identityId, tokenContractId, tokenPosition,
                recipientId, amount.toNativeLongBits(), publicNote, signingKeyId, signerHandle, waitResultOut,
            )
        }
    }

    /** Freeze [frozenIdentityId]'s entire balance. */
    suspend fun freeze(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendFrozenFunds(
            TokenWritesNative.FrozenFundsAction.FREEZE, identityId, tokenContractId, tokenPosition, frozenIdentityId,
            publicNote, groupAction, signingKeyId, signerHandle, wantWaitResult = false,
        )
    }

    /**
     * [freeze] with the evidence of its waits, or why the call handed out none: the same call,
     * refusing, failing and succeeding exactly as it does. Its one step is
     * [WriteStep.TokenFreeze][org.dashfoundation.dashsdk.batch.WriteStep.TokenFreeze]. Port of
     * Swift's `ManagedPlatformWallet.tokenFreezeWithWaitResult`. See [Tokens] for what a returned
     * result, a thrown error and an evidence with no steps mean.
     */
    suspend fun freezeWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendFrozenFunds(
                TokenWritesNative.FrozenFundsAction.FREEZE, identityId, tokenContractId, tokenPosition, frozenIdentityId,
                publicNote, groupAction, signingKeyId, signerHandle, wantWaitResult = true,
            ),
        )
    }

    /** Unfreeze [frozenIdentityId]'s frozen balance. */
    suspend fun unfreeze(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendFrozenFunds(
            TokenWritesNative.FrozenFundsAction.UNFREEZE, identityId, tokenContractId, tokenPosition, frozenIdentityId,
            publicNote, groupAction, signingKeyId, signerHandle, wantWaitResult = false,
        )
    }

    /**
     * [unfreeze] with the evidence of its waits, as [freezeWithWaitResult]. Its one step is
     * [WriteStep.TokenUnfreeze][org.dashfoundation.dashsdk.batch.WriteStep.TokenUnfreeze]. Port of
     * Swift's `ManagedPlatformWallet.tokenUnfreezeWithWaitResult`.
     */
    suspend fun unfreezeWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendFrozenFunds(
                TokenWritesNative.FrozenFundsAction.UNFREEZE, identityId, tokenContractId, tokenPosition, frozenIdentityId,
                publicNote, groupAction, signingKeyId, signerHandle, wantWaitResult = true,
            ),
        )
    }

    /** Destroy [frozenIdentityId]'s frozen balance. */
    suspend fun destroyFrozenFunds(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendFrozenFunds(
            TokenWritesNative.FrozenFundsAction.DESTROY, identityId, tokenContractId, tokenPosition, frozenIdentityId,
            publicNote, groupAction, signingKeyId, signerHandle, wantWaitResult = false,
        )
    }

    /**
     * [destroyFrozenFunds] with the evidence of its waits, as [freezeWithWaitResult]. Its one step
     * is [WriteStep.TokenDestroyFrozenFunds][org.dashfoundation.dashsdk.batch.WriteStep.TokenDestroyFrozenFunds].
     * Port of Swift's `ManagedPlatformWallet.tokenDestroyFrozenFundsWithWaitResult`.
     */
    suspend fun destroyFrozenFundsWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendFrozenFunds(
                TokenWritesNative.FrozenFundsAction.DESTROY, identityId, tokenContractId, tokenPosition, frozenIdentityId,
                publicNote, groupAction, signingKeyId, signerHandle, wantWaitResult = true,
            ),
        )
    }

    private fun sendFrozenFunds(
        kind: TokenWritesNative.FrozenFundsAction,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String?,
        groupAction: GroupAction,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String? {
        validateSelectors(tokenPosition, signingKeyId)
        val g = groupAction.flatten()
        return mapNativeErrors {
            native.frozenFunds(
                kind, walletHandle, identityId, tokenContractId, tokenPosition,
                frozenIdentityId, publicNote,
                g.kind, g.position, g.actionId, g.actionIsProposer,
                signingKeyId, signerHandle, wantWaitResult,
            )
        }
    }

    /** Pause all operations for the token. */
    suspend fun pause(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendEmergency(true, identityId, tokenContractId, tokenPosition, publicNote, groupAction, signingKeyId, signerHandle, false)
    }

    /**
     * [pause] with the evidence of its waits, as [freezeWithWaitResult]. Its one step is
     * [WriteStep.TokenPause][org.dashfoundation.dashsdk.batch.WriteStep.TokenPause]. Port of
     * Swift's `ManagedPlatformWallet.tokenPauseWithWaitResult`.
     */
    suspend fun pauseWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendEmergency(true, identityId, tokenContractId, tokenPosition, publicNote, groupAction, signingKeyId, signerHandle, true),
        )
    }

    /** Resume all operations for the token. */
    suspend fun resume(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendEmergency(false, identityId, tokenContractId, tokenPosition, publicNote, groupAction, signingKeyId, signerHandle, false)
    }

    /**
     * [resume] with the evidence of its waits, as [freezeWithWaitResult]. Its one step is
     * [WriteStep.TokenResume][org.dashfoundation.dashsdk.batch.WriteStep.TokenResume]. Port of
     * Swift's `ManagedPlatformWallet.tokenResumeWithWaitResult`.
     */
    suspend fun resumeWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendEmergency(false, identityId, tokenContractId, tokenPosition, publicNote, groupAction, signingKeyId, signerHandle, true),
        )
    }

    private fun sendEmergency(
        pause: Boolean,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        publicNote: String?,
        groupAction: GroupAction,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String? {
        validateSelectors(tokenPosition, signingKeyId)
        val g = groupAction.flatten()
        return mapNativeErrors {
            native.emergency(
                pause, walletHandle, identityId, tokenContractId, tokenPosition, publicNote,
                g.kind, g.position, g.actionId, g.actionIsProposer,
                signingKeyId, signerHandle, wantWaitResult,
            )
        }
    }

    /** Set the direct-purchase price. [pricePerToken] == 0 disables direct purchase. */
    suspend fun setPrice(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        pricePerToken: ULong,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendSetPrice(identityId, tokenContractId, tokenPosition, pricePerToken, publicNote, groupAction, signingKeyId, signerHandle, false)
    }

    /**
     * [setPrice] with the evidence of its waits, as [freezeWithWaitResult]. Its one step is
     * [WriteStep.TokenSetPrice][org.dashfoundation.dashsdk.batch.WriteStep.TokenSetPrice]. Port of
     * Swift's `ManagedPlatformWallet.tokenSetPriceWithWaitResult`.
     */
    suspend fun setPriceWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        pricePerToken: ULong,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendSetPrice(identityId, tokenContractId, tokenPosition, pricePerToken, publicNote, groupAction, signingKeyId, signerHandle, true),
        )
    }

    private fun sendSetPrice(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        pricePerToken: ULong,
        publicNote: String?,
        groupAction: GroupAction,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String? {
        validateSelectors(tokenPosition, signingKeyId)
        val g = groupAction.flatten()
        return mapNativeErrors {
            native.setPrice(
                walletHandle, identityId, tokenContractId, tokenPosition,
                pricePerToken.toNativeLongBits(), publicNote,
                g.kind, g.position, g.actionId, g.actionIsProposer,
                signingKeyId, signerHandle, wantWaitResult,
            )
        }
    }

    /** Purchase [amount] at the set price for [expectedTotalCost] credits. */
    suspend fun purchase(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        expectedTotalCost: ULong,
        signingKeyId: Int,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendPurchase(identityId, tokenContractId, tokenPosition, amount, expectedTotalCost, signingKeyId, signerHandle, false)
    }

    /**
     * [purchase] with the evidence of its waits, as [freezeWithWaitResult]. Its one step is
     * [WriteStep.TokenDirectPurchase][org.dashfoundation.dashsdk.batch.WriteStep.TokenDirectPurchase].
     * Port of Swift's `ManagedPlatformWallet.tokenPurchaseWithWaitResult`.
     */
    suspend fun purchaseWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        expectedTotalCost: ULong,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendPurchase(identityId, tokenContractId, tokenPosition, amount, expectedTotalCost, signingKeyId, signerHandle, true),
        )
    }

    private fun sendPurchase(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: ULong,
        expectedTotalCost: ULong,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String? {
        validateSelectors(tokenPosition, signingKeyId)
        require(amount > 0u) { "amount must be positive, got $amount" }
        return mapNativeErrors {
            native.purchase(
                walletHandle, identityId, tokenContractId, tokenPosition,
                amount.toNativeLongBits(), expectedTotalCost.toNativeLongBits(),
                signingKeyId, signerHandle, wantWaitResult,
            )
        }
    }

    /** Claim a distribution payout of [distributionType] (pre-programmed / perpetual / once per identity). */
    suspend fun claim(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        distributionType: TokenDistributionType,
        publicNote: String? = null,
        signingKeyId: Int,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendClaim(identityId, tokenContractId, tokenPosition, distributionType, publicNote, signingKeyId, signerHandle, false)
    }

    /**
     * [claim] with the evidence of its waits, as [freezeWithWaitResult]. Its one step is
     * [WriteStep.TokenClaim][org.dashfoundation.dashsdk.batch.WriteStep.TokenClaim]. Port of
     * Swift's `ManagedPlatformWallet.tokenClaimWithWaitResult`.
     */
    suspend fun claimWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        distributionType: TokenDistributionType,
        publicNote: String? = null,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendClaim(identityId, tokenContractId, tokenPosition, distributionType, publicNote, signingKeyId, signerHandle, true),
        )
    }

    private fun sendClaim(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        distributionType: TokenDistributionType,
        publicNote: String?,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String? {
        validateSelectors(tokenPosition, signingKeyId)
        return mapNativeErrors {
            native.claim(
                walletHandle, identityId, tokenContractId, tokenPosition,
                distributionType.value, publicNote, signingKeyId, signerHandle, wantWaitResult,
            )
        }
    }

    /**
     * Update the token configuration. [change] renders the FFI change-item
     * tag + JSON payload (every [TokenConfigChange] kind the Swift SDK
     * offers; see `TokenConfigChanges.kt`). Returns what the update did: still pending
     * (a group action), or applied with the contract it produced (or why
     * that contract could not be fetched), for the host to store. If the
     * caller is cancelled after the native call completed, the outcome is
     * still returned (see `opReturningCompletedResult`), so a confirmed
     * update is never reported only as a cancellation.
     */
    suspend fun updateConfig(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        change: TokenConfigChange,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): TokenConfigUpdateOutcome = updateConfigTagged(
        identityId, tokenContractId, tokenPosition, change.tag, change.payloadJson,
        publicNote, groupAction, signingKeyId, signerHandle,
    )

    /**
     * [updateConfig] with the evidence of its waits beside the outcome: the same call, refusing,
     * failing and succeeding exactly as it does. Its one step is
     * [WriteStep.TokenConfigUpdate][org.dashfoundation.dashsdk.batch.WriteStep.TokenConfigUpdate].
     * Port of Swift's `ManagedPlatformWallet.tokenUpdateConfigWithWaitResult`. See [Tokens] for
     * what a returned result, a thrown error and an evidence with no steps mean.
     */
    suspend fun updateConfigWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        change: TokenConfigChange,
        publicNote: String? = null,
        groupAction: GroupAction = GroupAction.None,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteResult<TokenConfigUpdateOutcome> = updateConfigTaggedWithWaitResult(
        identityId, tokenContractId, tokenPosition, change.tag, change.payloadJson,
        publicNote, groupAction, signingKeyId, signerHandle,
    )

    /**
     * The call both `updateConfig` forms make: the change as the FFI's
     * `(tag, payloadJson)` (the co-sign form sends back the pair Rust gave).
     */
    @Suppress("LongParameterList")
    internal suspend fun updateConfigTagged(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        tag: Int,
        payloadJson: String,
        publicNote: String?,
        groupAction: GroupAction,
        signingKeyId: Int,
        signerHandle: Long,
    ): TokenConfigUpdateOutcome = gate.opReturningCompletedResult {
        sendConfigUpdate(identityId, tokenContractId, tokenPosition, tag, payloadJson, publicNote, groupAction, signingKeyId, signerHandle, null)
    }

    /** [updateConfigTagged] with the evidence of its waits. */
    @Suppress("LongParameterList")
    internal suspend fun updateConfigTaggedWithWaitResult(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        tag: Int,
        payloadJson: String,
        publicNote: String?,
        groupAction: GroupAction,
        signingKeyId: Int,
        signerHandle: Long,
    ): WalletWriteResult<TokenConfigUpdateOutcome> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val outcome = sendConfigUpdate(
            identityId, tokenContractId, tokenPosition, tag, payloadJson, publicNote, groupAction, signingKeyId, signerHandle, out,
        )
        walletWriteResult(out) { outcome }
    }

    @Suppress("LongParameterList")
    private fun sendConfigUpdate(
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        tag: Int,
        payloadJson: String,
        publicNote: String?,
        groupAction: GroupAction,
        signingKeyId: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): TokenConfigUpdateOutcome {
        validateSelectors(tokenPosition, signingKeyId)
        val g = groupAction.flatten()
        val outcome = mapNativeErrors {
            native.updateConfig(
                walletHandle, identityId, tokenContractId, tokenPosition,
                tag, payloadJson, publicNote,
                g.kind, g.position, g.actionId, g.actionIsProposer,
                signingKeyId, signerHandle, waitResultOut,
            )
        }
        // The update already went through: an outcome Kotlin cannot read
        // carries Rust's handback class.
        return readingPaidOutput("token config update outcome") {
            TokenConfigUpdateOutcome.fromJson(
                outcome ?: throw IllegalStateException("token config update returned no outcome"),
            )
        }
    }

    /**
     * Validate the selectors every token action carries before they cross
     * JNI: [tokenPosition] is a u16 contract position and [signingKeyId] an
     * identity key id (u32) — both signed ints Kotlin-side.
     */
    private fun validateSelectors(tokenPosition: Int, signingKeyId: Int) {
        require(tokenPosition in 0..0xFFFF) {
            "tokenPosition must be in 0..65535, got $tokenPosition"
        }
        require(signingKeyId >= 0) { "signingKeyId must be non-negative, got $signingKeyId" }
    }
}

/** Distribution type for [Tokens.claim] — mirrors the FFI discriminant. */
enum class TokenDistributionType(val value: Int) {
    PRE_PROGRAMMED(0),
    PERPETUAL(1),
    /** A fixed amount every identity may claim exactly once. */
    ONCE_PER_IDENTITY(2),
}

/**
 * A token-configuration change for [Tokens.updateConfig], rendered to the
 * flat `(tag, payloadJson)` the FFI decodes
 * (`rs-platform-wallet-ffi/src/tokens/update_config.rs`). The FFI decodes
 * MaxSupply (tag 0), MarketplaceTradeMode (tag 1),
 * NewTokensDestinationIdentity (tag 2), MintingAllowChoosingDestination
 * (tag 3), MainControlGroup (tag 4), MinimumPoolNotesForOutgoing (tag 5)
 * the 26 items that name who may do something (tags 6 to 31),
 * Conventions (tag 32) and PerpetualDistribution (tag 33). This type offers
 * every one the Swift `TokenConfigChange` offers: all but
 * PerpetualDistribution, which Platform refuses at protocol version 16. The
 * kinds other than MaxSupply are in `TokenConfigChanges.kt`.
 */
sealed class TokenConfigChange {

    /** The FFI change-item tag. */
    abstract val tag: Int

    /** The per-tag JSON payload string. */
    abstract val payloadJson: String

    /**
     * Set (or, with [newMaxSupply] null, remove) the token's max supply.
     * Renders `{"newMaxSupply":"<u64>"}` or `{"newMaxSupply":null}`; the
     * value is a decimal string so the full u64 range survives JSON.
     */
    data class MaxSupply(val newMaxSupply: ULong?) : TokenConfigChange() {
        override val tag: Int = 0
        override val payloadJson: String =
            if (newMaxSupply == null) {
                "{\"newMaxSupply\":null}"
            } else {
                "{\"newMaxSupply\":\"$newMaxSupply\"}"
            }
    }

    /**
     * MarketplaceTradeMode: the token's configuration for trading through
     * Platform. Changing it places no order. Platform decides whether the token
     * may become tradeable (it must be transferable, and the network at protocol
     * version 17 or later) and refuses the update otherwise.
     */
    data class MarketplaceTradeMode(val tradeMode: TokenTradeMode) : TokenConfigChange() {
        override val tag: Int = 1
        override val payloadJson: String = "{\"tradeMode\":\"${tradeMode.wireName}\"}"
    }

    /**
     * NewTokensDestinationIdentity: the identity newly minted tokens go to when
     * the mint names no recipient (32 bytes). `null` removes it.
     */
    class NewTokensDestinationIdentity(val identityId: ByteArray?) : TokenConfigChange() {
        override val tag: Int = 2
        override val payloadJson: String =
            if (identityId == null) "{\"identityId\":null}" else "{\"identityId\":\"${base58Encode(identityId)}\"}"

        override fun equals(other: Any?): Boolean {
            if (other !is NewTokensDestinationIdentity) return false
            val a = identityId
            val b = other.identityId
            return if (a == null) b == null else b != null && a.contentEquals(b)
        }

        override fun hashCode(): Int = identityId?.contentHashCode() ?: 0
    }

    /** MintingAllowChoosingDestination: whether a mint may name its own recipient. */
    data class MintingAllowChoosingDestination(val allow: Boolean) : TokenConfigChange() {
        override val tag: Int = 3
        override val payloadJson: String = "{\"allow\":$allow}"
    }

    /**
     * MainControlGroup: the contract group that rules naming the main group
     * refer to. `null` removes it. A position Platform cannot hold is refused by
     * Rust.
     */
    data class MainControlGroup(val position: Int?) : TokenConfigChange() {
        override val tag: Int = 4
        override val payloadJson: String =
            if (position == null) "{\"groupPosition\":null}" else "{\"groupPosition\":$position}"
    }

    /**
     * MinimumPoolNotesForOutgoing: how many notes the token's shielded pool must
     * hold before notes may leave it. Only a token with a shielded pool has the
     * setting.
     */
    data class MinimumPoolNotesForOutgoing(val minimumPoolNotes: ULong) : TokenConfigChange() {
        override val tag: Int = 5
        override val payloadJson: String = "{\"minimumPoolNotes\":\"$minimumPoolNotes\"}"
    }

    /**
     * One of the 26 items that name who may do something, and who it names from
     * now on. Platform decides whether the change is allowed and refuses a group
     * or an identity that does not exist (except for the trade mode and perpetual
     * distribution rules, whose identity it does not look up).
     */
    data class ActionTakers(val item: TokenConfigRuleItem, val takers: TokenActionTakers) : TokenConfigChange() {
        override val tag: Int = item.tag
        override val payloadJson: String = "{\"actionTakers\":${takers.json}}"
    }

    /**
     * Conventions: the token's names by language code and its decimals. The
     * change replaces all of them at once, so it carries the localizations that
     * stay as well as the ones that change.
     */
    data class Conventions(val conventions: TokenConventions) : TokenConfigChange() {
        override val tag: Int = 32
        override val payloadJson: String = "{\"conventions\":${conventions.json}}"
    }
}
