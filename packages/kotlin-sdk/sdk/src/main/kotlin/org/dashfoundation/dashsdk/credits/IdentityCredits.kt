package org.dashfoundation.dashsdk.credits

import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.walletWriteResult
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationCredit
import org.dashfoundation.dashsdk.wallet.encodeDestinationCredits
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult

import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.AssetLockBuiltBridge
import org.dashfoundation.dashsdk.ffi.CreditsNative
import org.dashfoundation.dashsdk.ffi.P2pqkhFundingNative
import org.dashfoundation.dashsdk.ffi.IdentityTopUpNativeResult
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock

/** Bytes of an outpoint as the JNI carries it: `txid[32] ‖ vout_le[4]`. */
private const val OUTPOINT_SIZE = 36

/**
 * The JNI calls behind [IdentityCredits]' top-ups that resume or pay through
 * an asset lock, as one seam so unit tests can stand in for the native
 * library, which Robolectric cannot load. Production uses [Jni].
 */
internal interface TopUpNative {
    fun topUpIdentityWithExistingAssetLock(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        identityId: ByteArray,
        coreSignerHandle: Long,
        consumeInvitationVoucher: Boolean,
        waitResultOut: Array<String?>?,
    ): Long

    fun topUpExternalIdentityFromCore(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        maxFeeDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
        outOutpoint: ByteArray,
        onAssetLockBuilt: AssetLockBuiltBridge?,
    ): Long

    fun resumeTopUpToRecordedRecipient(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): IdentityTopUpNativeResult

    fun assignTopUpRecipient(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        identityId: ByteArray,
        acknowledgeUnknownConsumption: Boolean,
    )

    /** [CreditsNative]'s exports. */
    object Jni : TopUpNative {
        override fun topUpIdentityWithExistingAssetLock(
            walletHandle: Long,
            outpointTxid: ByteArray,
            outpointVout: Int,
            identityId: ByteArray,
            coreSignerHandle: Long,
            consumeInvitationVoucher: Boolean,
            waitResultOut: Array<String?>?,
        ): Long = CreditsNative.topUpIdentityWithExistingAssetLock(
            walletHandle,
            outpointTxid,
            outpointVout,
            identityId,
            coreSignerHandle,
            consumeInvitationVoucher,
            waitResultOut,
        )

        override fun topUpExternalIdentityFromCore(
            walletHandle: Long,
            identityId: ByteArray,
            amountDuffs: Long,
            maxFeeDuffs: Long,
            accountIndex: Int,
            coreSignerHandle: Long,
            outOutpoint: ByteArray,
            onAssetLockBuilt: AssetLockBuiltBridge?,
        ): Long = CreditsNative.topUpExternalIdentityFromCore(
            walletHandle,
            identityId,
            amountDuffs,
            maxFeeDuffs,
            accountIndex,
            coreSignerHandle,
            outOutpoint,
            onAssetLockBuilt,
        )

        override fun resumeTopUpToRecordedRecipient(
            walletHandle: Long,
            outpointTxid: ByteArray,
            outpointVout: Int,
            coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): IdentityTopUpNativeResult = CreditsNative.resumeTopUpToRecordedRecipient(
            walletHandle,
            outpointTxid,
            outpointVout,
            coreSignerHandle,
            waitResultOut,
        )

        override fun assignTopUpRecipient(
            walletHandle: Long,
            outpointTxid: ByteArray,
            outpointVout: Int,
            identityId: ByteArray,
            acknowledgeUnknownConsumption: Boolean,
        ) = CreditsNative.assignTopUpRecipient(
            walletHandle,
            outpointTxid,
            outpointVout,
            identityId,
            acknowledgeUnknownConsumption,
        )
    }
}

/**
 * Outcome of [IdentityCredits.resumeTopUpToRecordedRecipient]: the identity the
 * lock paid (32 bytes; in this wallet or not) and its proved new balance.
 */
class IdentityTopUpResult(
    val identityId: ByteArray,
    val newBalance: Long,
) {
    override fun equals(other: Any?): Boolean =
        other is IdentityTopUpResult &&
            identityId.contentEquals(other.identityId) &&
            newBalance == other.newBalance

    override fun hashCode(): Int = identityId.contentHashCode() * 31 + newBalance.hashCode()

    override fun toString(): String = "IdentityTopUpResult(newBalance=$newBalance)"
}

/**
 * The JNI call behind [IdentityCredits.topUpIdentityFromAddresses] and the deprecated
 * [IdentityCredits.topUpFromAddresses]. [waitResultOut] is null, or a one-element array that
 * receives the write's evidence; the deprecated call is passed null and hands out none.
 */
internal fun interface AddressTopUpNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        inputsBlob: ByteArray,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long
}

/** The JNI call behind [IdentityCredits.topUpIdentityFromAccountAddresses]. */
internal fun interface AccountAddressTopUpNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        accountIndex: Int,
        amountCredits: Long,
        feeReserveCredits: Long,
        signerHandle: Long,
        resolverHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long
}

/** The JNI call behind [IdentityCredits.transferToDestinations]. */
internal fun interface DestinationTransferNativeCall {
    fun call(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        outputsBlob: ByteArray,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long
}

/**
 * The JNI call behind [IdentityCredits.transfer]: returns the write's evidence when
 * [wantWaitResult] is set and the wallet wrote it, null otherwise.
 */
internal fun interface CreditTransferNativeCall {
    fun call(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        toIdentityId: ByteArray,
        amount: Long,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}

/** The `CreditsNative.transferCreditsToAddresses` call, a seam for the JVM tests. */
internal fun interface AddressTransferNativeCall {
    fun call(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        outputsBlob: ByteArray,
        signerHandle: Long,
    ): Long
}

/** The JNI call behind [IdentityCredits.withdraw], returning as [CreditTransferNativeCall] does. */
internal fun interface CreditWithdrawalNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        amount: Long,
        toAddress: String,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?
}

/** The JNI call behind [IdentityCredits.topUpFromCore]. */
internal fun interface CoreTopUpNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long
}

/**
 * One Platform-address funding input for an identity top-up — port of the
 * `IdentityAddressInput` tuple the Swift `TopUpIdentityView` packs. Encodes
 * to the flat blob [CreditsNative.topUpIdentityFromAddresses] consumes.
 *
 * @property addressType 0 = P2PKH, 1 = P2SH.
 * @property hash the 20-byte address hash.
 * @property credits credits to spend from this address.
 */
data class FundingInput(
    val addressType: Int,
    val hash: ByteArray,
    val credits: Long,
) {
    init {
        require(hash.size == 20) { "FundingInput.hash must be 20 bytes, got ${hash.size}" }
        require(credits > 0) { "FundingInput.credits must be positive, got $credits" }
        // The row carries the type as one byte; a wider value would be truncated to another
        // type (256 → 0, P2PKH) and the signer asked to authorize an address the caller did
        // not name. Which byte values are supported stays Rust's decision.
        require(addressType in 0..255) {
            "FundingInput.addressType must fit in a u8, got $addressType"
        }
    }

    override fun equals(other: Any?): Boolean =
        other is FundingInput &&
            addressType == other.addressType &&
            hash.contentEquals(other.hash) &&
            credits == other.credits

    override fun hashCode(): Int =
        (31 * addressType + hash.contentHashCode()) * 31 + credits.hashCode()

    companion object {
        /**
         * Serialize [inputs] to the big-endian blob the top-up FFI reads:
         * `u32 rowCount` then per row `u8 addressType, u8[20] hash, u64 credits`.
         */
        fun encode(inputs: List<FundingInput>): ByteArray {
            val out = java.io.ByteArrayOutputStream()
            val dos = java.io.DataOutputStream(out)
            dos.writeInt(inputs.size) // u32 big-endian
            for (input in inputs) {
                dos.writeByte(input.addressType)
                dos.write(input.hash)
                dos.writeLong(input.credits) // u64 big-endian
            }
            return out.toByteArray()
        }
    }
}

/**
 * Thin wrapper over the credits JNI surface (`CreditsNative`) — port of
 * the credit-movement slice of `ManagedPlatformWallet.swift`
 * (`transferCredits`, `withdrawCredits`, `topUpFromAddresses`).
 *
 * Every method is a single FFI call marshalled onto [Dispatchers.IO] and
 * routed through [mapNativeErrors]; no orchestration lives here (see
 * `packages/kotlin-sdk/CLAUDE.md`). The handles are supplied by the caller
 * — `PlatformWalletManager` owns the `signerHandle`, `ManagedPlatformWallet`
 * owns the wallet handle.
 *
 * A write whose `_with_wait_result` C function the reference Swift app calls
 * has a `...WithWaitResult` form beside its plain one, as Swift's
 * `ManagedPlatformWallet` has: the same call, refusing, failing and
 * succeeding exactly as the plain form does, that also hands back the
 * evidence of its waits ([WalletWriteResult], or [WalletWriteEvidenceResult]
 * alone for a write that returns nothing). The plain form asks for none and
 * reads none. A returned result means the write succeeded; a thrown error is
 * the plain form's, and does not by itself mean that nothing was sent: read
 * its payment class ([DashSdkError.delivery], [DashSdkError.isRetryable])
 * and resolve the wallet's pending operation
 * ([pendingOperations][org.dashfoundation.dashsdk.wallet.pendingOperations])
 * before running the write again.
 *
 * The native call cannot observe cancellation, so a write can complete after
 * its caller was cancelled. Every write that moves credits, plain form and
 * twin alike, then still returns its result to the immediate caller
 * ([opReturningCompletedResult][org.dashfoundation.dashsdk.wallet.opReturningCompletedResult]),
 * so a completed payment is never hidden; the calling coroutine stays
 * cancelled, so record the result before suspending again.
 */
class IdentityCredits internal constructor(
    private val gate: org.dashfoundation.dashsdk.wallet.TeardownGate? = null,
    private val native: TopUpNative = TopUpNative.Jni,
    private val addressTopUpNative: AddressTopUpNativeCall =
        AddressTopUpNativeCall(CreditsNative::topUpIdentityFromAddresses),
    @Suppress("DEPRECATION")
    private val managedAddressTopUpNative: AddressTopUpNativeCall =
        AddressTopUpNativeCall { walletHandle, identityId, inputsBlob, signerHandle, _ ->
            CreditsNative.topUpFromAddresses(walletHandle, identityId, inputsBlob, signerHandle)
        },
    private val destinationTransferNative: DestinationTransferNativeCall =
        DestinationTransferNativeCall(CreditsNative::transferCreditsToAddressesTyped),
    private val addressTransferNative: AddressTransferNativeCall =
        AddressTransferNativeCall(CreditsNative::transferCreditsToAddresses),
    private val accountAddressTopUpNative: AccountAddressTopUpNativeCall =
        AccountAddressTopUpNativeCall(P2pqkhFundingNative::topUpIdentity),
    private val transferNative: CreditTransferNativeCall =
        CreditTransferNativeCall(CreditsNative::transferCredits),
    private val withdrawalNative: CreditWithdrawalNativeCall =
        CreditWithdrawalNativeCall(CreditsNative::withdrawCredits),
    private val coreTopUpNative: CoreTopUpNativeCall =
        CoreTopUpNativeCall(CreditsNative::topUpIdentityFromCore),
    /**
     * The owning manager's signer handle, read inside [gate]: the manager
     * closes that signer only after the gate has drained, so a call holding
     * the gate can never borrow a freed one. Null for a facade without a manager.
     */
    private val managerSignerHandle: (() -> Long)? = null,
    /** The owning manager's mnemonic resolver handle, read as [managerSignerHandle] is. */
    private val managerMnemonicResolverHandle: (() -> Long)? = null,
    /** Rust's handback failure for a paid call's output ([handbackFailure]); tests replace it. */
    private val handback: (String, Throwable) -> DashSdkError = ::handbackFailure,
) {

    /**
     * Resume a top-up from [lock]'s exact persisted outpoint. Rust remains
     * authoritative for rebroadcast, proof acquisition, and consumption;
     * Kotlin never creates a second funding transaction. Invitation locks
     * are rejected and generic recovery always passes `false` for voucher
     * consumption.
     */
    suspend fun resumeTopUpWithExistingAssetLock(
        walletHandle: Long,
        identityId: ByteArray,
        lock: TrackedAssetLock,
        coreSignerHandle: Long,
    ): Long = gate.opReturningCompletedResult {
        resumeTopUp(walletHandle, identityId, lock, coreSignerHandle, waitResultOut = null)
    }

    /**
     * [resumeTopUpWithExistingAssetLock] with the evidence of its waits beside the new
     * balance: the same call, refusing, failing and succeeding exactly as it does. Port of
     * Swift's `ManagedPlatformWallet.resumeTopUpWithAssetLockWithWaitResult`
     * (`consumeInvitationVoucher: false`). See [IdentityCredits] for what a returned
     * result and a thrown error mean.
     */
    suspend fun resumeTopUpWithExistingAssetLockWithWaitResult(
        walletHandle: Long,
        identityId: ByteArray,
        lock: TrackedAssetLock,
        coreSignerHandle: Long,
    ): WalletWriteResult<Long> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balance = resumeTopUp(walletHandle, identityId, lock, coreSignerHandle, out)
        walletWriteResult(out, handback) { balance }
    }

    private fun resumeTopUp(
        walletHandle: Long,
        identityId: ByteArray,
        lock: TrackedAssetLock,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long {
        require(identityId.size == 32) {
            "identityId must be exactly 32 bytes, got ${identityId.size}"
        }
        require(
            lock.fundingType == TrackedAssetLock.FundingType.IDENTITY_TOP_UP ||
                lock.fundingType == TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND,
        ) {
            "top-up recovery requires funding type 1 or 2, got ${lock.fundingType.raw}"
        }
        return mapNativeErrors {
            native.topUpIdentityWithExistingAssetLock(
                walletHandle = walletHandle,
                outpointTxid = lock.outpointTxid,
                outpointVout = lock.outpointVout,
                identityId = identityId,
                coreSignerHandle = coreSignerHandle,
                consumeInvitationVoucher = false,
                waitResultOut = waitResultOut,
            )
        }
    }

    /**
     * Reclaim an unclaimed DIP-13 invitation voucher as credits on an
     * existing identity — the "top-up" reclaim target. Consumes the
     * voucher's asset lock (the DASH was OP_RETURN-burned at create; the
     * value returns as identity **credits**, never L1 Dash). The invitee
     * can no longer claim afterwards. ← Swift
     * `ManagedPlatformWallet.resumeTopUpWithAssetLock(consumeInvitationVoucher: true)`
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift).
     *
     * Takes the raw outpoint (from the invitation row's `rawOutPoint` —
     * txid wire order + vout), not a [TrackedAssetLock]: invitation locks
     * are deliberately excluded from the generic tracked-lock recovery
     * model. `consumeInvitationVoucher = true` is the explicit
     * authorization Rust core requires to consume an invitation-typed
     * lock; this is one of the two call sites in the SDK that pass it.
     *
     * A voucher already claimed (or already reclaimed) is rejected
     * deterministically by Platform — the caller classifies that failure
     * (see the reclaim sheet's outcome classifier).
     *
     * @return the identity's new credit balance.
     */
    suspend fun reclaimInvitationAsTopUp(
        walletHandle: Long,
        identityId: ByteArray,
        outPointTxid: ByteArray,
        outPointVout: Int,
        coreSignerHandle: Long,
    ): Long = gate.opReturningCompletedResult {
        reclaimAsTopUp(walletHandle, identityId, outPointTxid, outPointVout, coreSignerHandle, waitResultOut = null)
    }

    /**
     * [reclaimInvitationAsTopUp] with the evidence of its waits beside the new balance: the
     * same call, refusing, failing and succeeding exactly as it does. Port of Swift's
     * `ManagedPlatformWallet.resumeTopUpWithAssetLockWithWaitResult`
     * (`consumeInvitationVoucher: true`). See [IdentityCredits] for what a returned result
     * and a thrown error mean.
     */
    suspend fun reclaimInvitationAsTopUpWithWaitResult(
        walletHandle: Long,
        identityId: ByteArray,
        outPointTxid: ByteArray,
        outPointVout: Int,
        coreSignerHandle: Long,
    ): WalletWriteResult<Long> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balance = reclaimAsTopUp(walletHandle, identityId, outPointTxid, outPointVout, coreSignerHandle, out)
        walletWriteResult(out, handback) { balance }
    }

    private fun reclaimAsTopUp(
        walletHandle: Long,
        identityId: ByteArray,
        outPointTxid: ByteArray,
        outPointVout: Int,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long {
        require(identityId.size == 32) {
            "identityId must be exactly 32 bytes, got ${identityId.size}"
        }
        require(outPointTxid.size == 32) {
            "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
        }
        require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
        return mapNativeErrors {
            native.topUpIdentityWithExistingAssetLock(
                walletHandle = walletHandle,
                outpointTxid = outPointTxid,
                outpointVout = outPointVout,
                identityId = identityId,
                coreSignerHandle = coreSignerHandle,
                consumeInvitationVoucher = true,
                waitResultOut = waitResultOut,
            )
        }
    }

    /**
     * Transfer [amount] credits from [fromIdentityId] to [toIdentityId]
     * (both 32 bytes), signed via [signerHandle].
     */
    suspend fun transfer(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        toIdentityId: ByteArray,
        amount: Long,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendTransfer(walletHandle, fromIdentityId, toIdentityId, amount, signerHandle, wantWaitResult = false)
    }

    /**
     * [transfer] with the evidence of its waits, or why the call handed out none: the same
     * call, refusing, failing and succeeding exactly as it does. Its one step,
     * [WriteStep.IdentityCreditTransfer][org.dashfoundation.dashsdk.batch.WriteStep.IdentityCreditTransfer],
     * holds what the wait established, or, when the wait returned no verified result,
     * [AbsentWait.ProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.ProvedByLaterRead]:
     * a proved block made afterwards holds this call's own transfer, with result code 0. Only such
     * a block shows a transfer executed, so this write gives no other absent reason. Port of
     * Swift's `ManagedPlatformWallet.transferCreditsWithWaitResult`.
     * See [IdentityCredits] for what a returned result and a thrown error mean.
     */
    suspend fun transferWithWaitResult(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        toIdentityId: ByteArray,
        amount: Long,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendTransfer(walletHandle, fromIdentityId, toIdentityId, amount, signerHandle, wantWaitResult = true),
            handback,
        )
    }

    private fun sendTransfer(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        toIdentityId: ByteArray,
        amount: Long,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String? {
        require(amount > 0) { "amount must be positive, got $amount" }
        return mapNativeErrors {
            transferNative.call(walletHandle, fromIdentityId, toIdentityId, amount, signerHandle, wantWaitResult)
        }
    }

    /**
     * Withdraw [amount] credits from [identityId] (32 bytes) to the
     * Base58Check Dash address [toAddress], signed via [signerHandle].
     *
     * The Core fee rate is fixed at
     * [org.dashfoundation.dashsdk.wallet.WithdrawalFees.defaultCoreFeePerByte]
     * (144 duffs/byte); this method takes no rate. From protocol version 14
     * the Core fee is taken out of [amount], so at that rate the minimum
     * withdrawal is 28,360,000 credits (versions 12 and 13: 1,000,000).
     * Non-positive amounts are rejected locally. Nothing here checks the
     * protocol minimum: an otherwise valid positive withdrawal below it is
     * signed and broadcast, and the node refuses it. Port of Swift's
     * `ManagedPlatformWallet.withdrawCredits(identityId:amount:toAddress:signer:)`.
     */
    suspend fun withdraw(
        walletHandle: Long,
        identityId: ByteArray,
        amount: Long,
        toAddress: String,
        signerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendWithdrawal(walletHandle, identityId, amount, toAddress, signerHandle, wantWaitResult = false)
    }

    /**
     * [withdraw] with the evidence of its waits, or why the call handed out none: the same
     * call, refusing, failing and succeeding exactly as it does. Its one step is
     * [WriteStep.IdentityCreditWithdrawal][org.dashfoundation.dashsdk.batch.WriteStep.IdentityCreditWithdrawal]. It holds what
     * the wait established, or, when the wait returned no verified result, names what the proved
     * reads made afterwards showed:
     * - [AbsentWait.ProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.ProvedByLaterRead]: a proved block holds this call's own withdrawal, with result code 0;
     * - [AbsentWait.EffectProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.EffectProvedByLaterRead]: only its effect was read, the nonce it signed used and a withdrawal document with
     *   its amount and script stored, which another withdrawal signed with the same nonce and the
     *   same terms would leave as well.
     *
     * Port of Swift's `ManagedPlatformWallet.withdrawCreditsWithWaitResult`. See
     * [IdentityCredits] for what a returned result and a thrown error mean.
     */
    suspend fun withdrawWithWaitResult(
        walletHandle: Long,
        identityId: ByteArray,
        amount: Long,
        toAddress: String,
        signerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        walletWriteEvidenceResult(
            sendWithdrawal(walletHandle, identityId, amount, toAddress, signerHandle, wantWaitResult = true),
            handback,
        )
    }

    private fun sendWithdrawal(
        walletHandle: Long,
        identityId: ByteArray,
        amount: Long,
        toAddress: String,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String? {
        require(amount > 0) { "amount must be positive, got $amount" }
        return mapNativeErrors {
            withdrawalNative.call(walletHandle, identityId, amount, toAddress, signerHandle, wantWaitResult)
        }
    }

    /**
     * Top up [identityId] (32 bytes) from Platform-address [inputs], whoever
     * owns the identity (one of the wallet's or someone else's), signed via
     * [signerHandle]. Rust fetches the identity from Platform, never adds it
     * to the wallet, and updates the balance of an identity the wallet
     * manages, so the caller does not decide whether it is its own. Returns
     * the identity's post-transition balance. Rust owns the input rules
     * (empty or overflowing inputs are refused there).
     *
     * Outcomes the caller must tell apart:
     * - [org.dashfoundation.dashsdk.errors.DashSdkError.NotFound]: Platform
     *   does not know the identity; nothing was signed or sent.
     * - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.IdentityLookupFailed]:
     *   the identity could not be read from Platform; nothing was signed or
     *   sent, and the call can be retried.
     * - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]:
     *   the top-up may have executed or may still execute. Do not submit it
     *   again; keep it pending. Nothing in the wallet holds its inputs, so a
     *   resubmission is signed with a fresh nonce and, if this one executed,
     *   pays twice (dashpay/platform#4270). A nonce refusal from Platform is
     *   reported this way too: this call never returns
     *   `ErrorAddressNonceMismatch` (native code 21).
     * - [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.NotFound]:
     *   the wallet was removed or re-created before anything was sent,
     *   including while the top-up was being signed.
     *
     * Cancellation: the native call cannot observe it, so a top-up can finish
     * after the caller was cancelled. Its balance is then still returned to
     * the immediate caller (see `TeardownGate.opReturningCompletedResult`),
     * but the calling coroutine stays cancelled: record the result before the
     * next cancellable suspension. Cancellation alone does not mean nothing
     * was sent.
     */
    suspend fun topUpIdentityFromAddresses(
        walletHandle: Long,
        identityId: ByteArray,
        inputs: List<FundingInput>,
        signerHandle: Long,
    ): Long = gate.opReturningCompletedResult {
        mapNativeErrors {
            addressTopUpNative.call(
                walletHandle,
                identityId,
                FundingInput.encode(inputs),
                signerHandle,
                null,
            )
        }
    }

    /**
     * [topUpIdentityFromAddresses] with the evidence of its waits beside the new balance: the
     * same call, refusing, failing and succeeding exactly as it does, and returned to a
     * cancelled caller as it is. Port of Swift's
     * `ManagedPlatformWallet.topUpIdentityFromAddressesWithWaitResult`. See [IdentityCredits]
     * for what a returned result and a thrown error mean.
     */
    suspend fun topUpIdentityFromAddressesWithWaitResult(
        walletHandle: Long,
        identityId: ByteArray,
        inputs: List<FundingInput>,
        signerHandle: Long,
    ): WalletWriteResult<Long> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balance = mapNativeErrors {
            addressTopUpNative.call(walletHandle, identityId, FundingInput.encode(inputs), signerHandle, out)
        }
        walletWriteResult(out, handback) { balance }
    }

    /**
     * Top up [identityId] (32 bytes), whoever owns it, by exactly
     * [amountCredits] from the Platform addresses of [accountIndex], Rust
     * choosing the inputs among the wallet's post-quantum (P2PQKH) addresses
     * as well as its P2PKH ones. Returns the identity's new balance. Port of
     * Swift's `topUpIdentityFromAccountAddresses(identityId:accountIndex:amountCredits:feeReserveCredits:signer:storage:)`.
     *
     * The first input in canonical address order (P2PKH before P2PQKH) pays
     * the fee on top of [amountCredits] and keeps [feeReserveCredits] to pay it
     * from, never less than the protocol's minimum, so 0 leaves the reserve to
     * Rust. What is kept and not charged stays on the address.
     *
     * The manager's own signer signs for the P2PKH addresses. The P2PQKH ones
     * are signed for in Rust, which reads the mnemonic through the manager's
     * resolver only when one of them may be spent from. Below protocol version
     * 16, which has no P2PQKH addresses, it is not read and the P2PKH
     * addresses alone pay.
     *
     * An account that cannot fund the top-up is refused before anything is
     * signed. The other outcomes, and what a cancelled caller receives, are as
     * for [topUpIdentityFromAddresses]. Read `p2pqkhAddresses()` on the wallet
     * for the new balances of the P2PQKH addresses.
     */
    suspend fun topUpIdentityFromAccountAddresses(
        walletHandle: Long,
        identityId: ByteArray,
        accountIndex: Int,
        amountCredits: Long,
        feeReserveCredits: Long = 0L,
    ): Long = gate.opReturningCompletedResult {
        topUpFromAccountAddresses(walletHandle, identityId, accountIndex, amountCredits, feeReserveCredits, null)
    }

    /**
     * [topUpIdentityFromAccountAddresses] with the evidence of its waits beside the new
     * balance: the same call, refusing, failing and succeeding exactly as it does, and
     * returned to a cancelled caller as it is. Port of Swift's
     * `topUpIdentityFromAccountAddressesWithWaitResult` (`ManagedPlatformWalletAccountAddressTopUp.swift`).
     * See [IdentityCredits] for what a returned result and a thrown error mean.
     */
    suspend fun topUpIdentityFromAccountAddressesWithWaitResult(
        walletHandle: Long,
        identityId: ByteArray,
        accountIndex: Int,
        amountCredits: Long,
        feeReserveCredits: Long = 0L,
    ): WalletWriteResult<Long> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balance =
            topUpFromAccountAddresses(walletHandle, identityId, accountIndex, amountCredits, feeReserveCredits, out)
        walletWriteResult(out, handback) { balance }
    }

    private fun topUpFromAccountAddresses(
        walletHandle: Long,
        identityId: ByteArray,
        accountIndex: Int,
        amountCredits: Long,
        feeReserveCredits: Long,
        waitResultOut: Array<String?>?,
    ): Long = mapNativeErrors {
        accountAddressTopUpNative.call(
            walletHandle,
            identityId,
            accountIndex,
            amountCredits,
            feeReserveCredits,
            checkNotNull(managerSignerHandle) { "this IdentityCredits has no manager signer" }(),
            checkNotNull(managerMnemonicResolverHandle) { "this IdentityCredits has no manager resolver" }(),
            waitResultOut,
        )
    }

    /**
     * Top up [identityId] (32 bytes), an identity the wallet manages, from
     * Platform-address [inputs], signed via [signerHandle]. Returns the
     * post-transition balance.
     *
     * **Deprecated:** use [topUpIdentityFromAddresses], which tops up any
     * identity and updates a managed one's balance the same way; this one
     * differs only in refusing an identity the wallet does not manage
     * (`IdentityNotFound`) before Platform is asked, and in reporting
     * Platform not showing the wallet's identity yet as the retryable
     * `IdentityBalanceUnavailable`.
     *
     * Outcomes: as for [topUpIdentityFromAddresses], except that
     * [org.dashfoundation.dashsdk.errors.DashSdkError.NotFound] means the
     * wallet does not manage the identity, and Platform returning no balance
     * for it is
     * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.IdentityBalanceUnavailable]
     * (nothing signed or sent; retryable).
     *
     * Cancellation: as for [topUpIdentityFromAddresses].
     */
    @Deprecated(
        "Use topUpIdentityFromAddresses, which tops up any identity.",
        ReplaceWith("topUpIdentityFromAddresses(walletHandle, identityId, inputs, signerHandle)"),
    )
    suspend fun topUpFromAddresses(
        walletHandle: Long,
        identityId: ByteArray,
        inputs: List<FundingInput>,
        signerHandle: Long,
    ): Long = gate.opReturningCompletedResult {
        mapNativeErrors {
            managedAddressTopUpNative.call(
                walletHandle,
                identityId,
                FundingInput.encode(inputs),
                signerHandle,
                null,
            )
        }
    }

    /**
     * Transfer credits from [fromIdentityId] (32 bytes) to one or more
     * Platform-address recipients ([outputs]), signed by the identity's
     * transfer key via [signerHandle] — the ID-11 path. Each output's
     * `credits` is the amount routed to that recipient address (the
     * [FundingInput] row shape is reused since it is the identical
     * `addressType / hash / credits` triple the FFI marshals). Returns the
     * sender's post-transfer credit balance.
     *
     * Cancellation: as for [transferToDestinations].
     */
    suspend fun transferToAddresses(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        outputs: List<FundingInput>,
        signerHandle: Long,
    ): Long = gate.opReturningCompletedResult {
        require(outputs.isNotEmpty()) { "outputs must not be empty" }
        mapNativeErrors {
            addressTransferNative.call(
                walletHandle,
                fromIdentityId,
                FundingInput.encode(outputs),
                signerHandle,
            )
        }
    }

    /**
     * [transferToAddresses] to recipients of any Platform address type: each
     * names its address as a
     * [org.dashfoundation.dashsdk.wallet.PlatformAddressDestination] (storage
     * bytes, 21 or 33 long), so a P2PQKH or P2PQSH address can be paid. A
     * [FundingInput] holds a 20-byte hash and so a P2PKH or P2SH address only,
     * which protocol version 16 no longer credits. Port of Swift's
     * `ManagedPlatformWallet.transferCreditsToAddresses(destinations:)`.
     *
     * Rust decodes every recipient and refuses a malformed or repeated one
     * before anything is signed; which address types may be credited is the
     * protocol's decision, and how many recipients a transfer needs is the
     * payment API's (an empty list goes to Rust, which refuses it). Returns
     * the sender's post-transfer credit balance.
     *
     * Cancellation: the native call cannot observe it, so a transfer can
     * finish after the caller was cancelled. Its balance is then still
     * returned to the immediate caller (see
     * `TeardownGate.opReturningCompletedResult`), but the calling coroutine
     * stays cancelled: record the result before the next cancellable
     * suspension. Cancellation alone does not mean nothing was sent.
     */
    suspend fun transferToDestinations(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        destinations: List<PlatformAddressDestinationCredit>,
        signerHandle: Long,
    ): Long = gate.opReturningCompletedResult {
        mapNativeErrors {
            destinationTransferNative.call(
                walletHandle,
                fromIdentityId,
                encodeDestinationCredits(destinations),
                signerHandle,
                null,
            )
        }
    }

    /**
     * [transferToDestinations] with the evidence of its waits beside the sender's new
     * balance: the same call, refusing, failing and succeeding exactly as it does, and
     * returned to a cancelled caller as it is. Its one step,
     * [WriteStep.IdentityCreditTransferToAddresses][org.dashfoundation.dashsdk.batch.WriteStep.IdentityCreditTransferToAddresses],
     * holds what the wait established, or, when the wait returned no verified result,
     * [AbsentWait.ProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.ProvedByLaterRead]:
     * a proved block made afterwards holds this call's own transfer, with result code 0. Only such
     * a block shows a transfer executed, so this write gives no other absent reason.
     * Port of Swift's `ManagedPlatformWallet.transferCreditsToAddressesWithWaitResult(destinations:)`.
     * See [IdentityCredits] for what a returned result and a thrown error mean.
     */
    suspend fun transferToDestinationsWithWaitResult(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        destinations: List<PlatformAddressDestinationCredit>,
        signerHandle: Long,
    ): WalletWriteResult<Long> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balance = mapNativeErrors {
            destinationTransferNative.call(
                walletHandle,
                fromIdentityId,
                encodeDestinationCredits(destinations),
                signerHandle,
                out,
            )
        }
        walletWriteResult(out, handback) { balance }
    }

    /**
     * Top up [identityId] (32 bytes) by building + broadcasting a **new
     * Core asset lock** — the ID-05 funding path (same mechanism as
     * identity registration), distinct from [topUpFromAddresses] (ID-06).
     * [amountDuffs] is the Dash amount in duffs to lock; [accountIndex]
     * selects the BIP44 standard account; [coreSignerHandle] is the
     * manager's `MnemonicResolverHandle`. Returns the post-transition
     * balance. Port of the create-identity funding path applied to an
     * existing identity.
     *
     * Refused with
     * [UnfinishedAssetLocks][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.UnfinishedAssetLocks]
     * while an unfinished lock of the wallet pays the same identity: nothing
     * was sent. That error says how the user goes on.
     */
    suspend fun topUpFromCore(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
    ): Long = gate.opReturningCompletedResult {
        topUpWithNewLock(walletHandle, identityId, amountDuffs, accountIndex, coreSignerHandle, waitResultOut = null)
    }

    /**
     * [topUpFromCore] with the evidence of its waits beside the new balance: the same call,
     * refusing, failing and succeeding exactly as it does. Its one step is
     * [WriteStep.IdentityTopUp][org.dashfoundation.dashsdk.batch.WriteStep.IdentityTopUp].
     * Port of Swift's `ManagedPlatformWallet.topUpIdentityWithFundingWithWaitResult`. See
     * [IdentityCredits] for what a returned result and a thrown error mean.
     */
    suspend fun topUpFromCoreWithWaitResult(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
    ): WalletWriteResult<Long> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val balance = topUpWithNewLock(walletHandle, identityId, amountDuffs, accountIndex, coreSignerHandle, out)
        walletWriteResult(out, handback) { balance }
    }

    private fun topUpWithNewLock(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long {
        require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        return mapNativeErrors {
            coreTopUpNative.call(walletHandle, identityId, amountDuffs, accountIndex, coreSignerHandle, waitResultOut)
        }
    }

    /**
     * Top up someone else's identity — [identityId] (32 bytes), one this
     * wallet does not manage — from a new Core asset lock funded by the
     * wallet's balance. Port of
     * `platform_wallet_top_up_external_identity_with_funding_signer`
     * (packages/rs-platform-wallet-ffi/src/identity_top_up.rs): Rust fetches
     * the identity from Platform, records it on the lock's row before the
     * broadcast and adds nothing to the wallet. Returns the identity's proved
     * post-transition balance.
     *
     * Refused before anything is built: an amount below Platform's top-up
     * minimum (native `ErrorInvalidParameter`), an identity Platform does not
     * know
     * ([DashSdkError.NotFound][org.dashfoundation.dashsdk.errors.DashSdkError.NotFound]),
     * a lookup Platform could not answer
     * ([IdentityLookupFailed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.IdentityLookupFailed]),
     * and a store that does not keep identity recipients. Also, as for
     * [topUpFromCore], a top-up beside an unfinished lock that pays the same
     * identity
     * ([UnfinishedAssetLocks][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.UnfinishedAssetLocks]).
     *
     * [onAssetLockBuilt] receives the outpoint of the lock this call built
     * as soon as it is built, before the lock's row is stored or it is
     * broadcast, so the host can record a top-up in flight that survives the
     * process being killed during the call, and resume or reconcile that lock.
     * It runs on the SDK's runtime worker thread, inside the native call:
     * record the outpoint (durably, if it has to survive a restart) and
     * return promptly, and do not call any wallet or SDK function from it.
     * Only if native could not reach it at build time is it called once the
     * native call returns, before its balance is returned or its error
     * thrown; it is never called twice. It is a recovery aid, not proof of
     * what was paid: whether a failure is safe to
     * retry is the error's to say ([DashSdkError.delivery] and
     * [DashSdkError.isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]),
     * whether or not the callback ran. A lock reported at build time can
     * still be removed before anything was sent, when its row could not be
     * stored: the call then fails with
     * [AssetLockAbandonedBeforeSend][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockAbandonedBeforeSend]
     * (code 93), its inputs released, so drop the record; a new call is
     * safe. When nothing was built, the callback is not called.
     * A failure carrying Rust's handback class (the outpoint or the result
     * could not be read, under heap pressure) may follow a completed payment:
     * reconcile it, never fund another, even though no callback ran.
     *
     * After it is called, a failure may leave the lock tracked, recording
     * [identityId]: never retry with a new lock; resume that outpoint's
     * [TrackedAssetLock] with [resumeTopUpToRecordedRecipient], or the
     * identity may be paid twice.
     * [TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]
     * means the lock may be on the network: resume it, after the next launch
     * if it is not tracked now. The one exception is
     * [TransactionBroadcastRejected][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastRejected]:
     * Core definitively rejected the lock, it was removed and its inputs
     * released, so a new call is safe. A resume refused with
     * [AssetLockNotTracked][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockNotTracked]
     * does not show that nothing was sent, so it is no reason to pay again.
     * An exception the callback throws (a cancellation included) does not
     * stop the top-up and never hides the payment's outcome: a native
     * failure is thrown with the callback's exception suppressed, and a
     * completed top-up is reported as a failure carrying Rust's handback
     * class, so the host holds the payment rather than funding another.
     *
     * [maxFeeDuffs] is the highest Core miner fee the lock may pay, the fee
     * the user approved; `null` sets no ceiling. A lock whose inputs would
     * cost more is refused before anything is tracked or sent, with
     * [AssetLockFeeAboveCeiling][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockFeeAboveCeiling]
     * carrying the fee it would pay; nothing was built, so a new call with
     * that fee approved is safe.
     *
     * The native call cannot observe cancellation, so a top-up can complete
     * after the caller was cancelled; its balance is then still returned
     * ([opReturningCompletedResult][org.dashfoundation.dashsdk.wallet.opReturningCompletedResult]),
     * so a completed payment is never hidden. Handle it before suspending
     * again.
     */
    suspend fun topUpExternalIdentityFromCore(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
        maxFeeDuffs: Long? = null,
        onAssetLockBuilt: (AssetLockBuiltOutPoint) -> Unit,
    ): Long = gate.opReturningCompletedResult {
        require(identityId.size == 32) {
            "identityId must be exactly 32 bytes, got ${identityId.size}"
        }
        require(maxFeeDuffs == null || maxFeeDuffs >= 0) {
            "maxFeeDuffs must be non-negative, got $maxFeeDuffs"
        }
        val outOutpoint = ByteArray(OUTPOINT_SIZE)
        // The native call's outcome is kept apart from the callback's, in
        // locals that allocate nothing (a primitive balance and the thrown
        // error as is): the payment may already have happened, so neither
        // the callback nor a failed allocation may replace it.
        var balance = 0L
        var nativeFailure: Throwable? = null
        // Set on the SDK's worker thread when native reports the build: the
        // callback was entered (`reportedAtBuild`, set only once the outpoint
        // is decoded, so a decoding failure leaves the after-call delivery
        // in place), and what was thrown, kept for after the call so it
        // cannot stop the top-up.
        val reportedAtBuild = AtomicBoolean(false)
        val buildCallbackFailure = AtomicReference<Throwable?>(null)
        val bridge = AssetLockBuiltBridge { raw ->
            try {
                val built = AssetLockBuiltOutPoint.fromRawBytes(raw)
                reportedAtBuild.set(true)
                onAssetLockBuilt(built)
            } catch (e: Throwable) {
                buildCallbackFailure.set(e)
            }
        }
        try {
            balance = mapNativeErrors {
                native.topUpExternalIdentityFromCore(
                    walletHandle,
                    identityId,
                    amountDuffs,
                    maxFeeDuffs ?: CreditsNative.NO_FEE_CEILING,
                    accountIndex,
                    coreSignerHandle,
                    outOutpoint,
                    bridge,
                )
            }
        } catch (e: Throwable) {
            nativeFailure = e
        }
        if (reportedAtBuild.get()) {
            buildCallbackFailure.get()?.let { e ->
                throw nativeFailure?.withBestEffortSuppressed(e)
                    ?: handback("the asset lock built callback", e)
            }
        } else if (outOutpoint.any { it != 0.toByte() }) {
            // Native could not reach the callback at build time, and a lock
            // was built, so its outpoint must reach the caller now, before
            // the outcome: a failure to read it (an OutOfMemoryError) carries
            // Rust's handback class, never no class.
            val built = try {
                readingPaidOutput("the built asset lock's outpoint", handback) {
                    AssetLockBuiltOutPoint.fromRawBytes(outOutpoint)
                }
            } catch (e: Throwable) {
                throw nativeFailure?.withBestEffortSuppressed(e) ?: e
            }
            try {
                onAssetLockBuilt(built)
            } catch (e: Throwable) {
                throw nativeFailure?.withBestEffortSuppressed(e)
                    ?: handback("the asset lock built callback", e)
            }
        } else {
            // Decoding the build-time outpoint failed and native returned
            // none (a lock abandoned before send, code 93, clears it): the
            // host never saw the lock, so the failure is not dropped.
            buildCallbackFailure.get()?.let { e ->
                throw nativeFailure?.withBestEffortSuppressed(e)
                    ?: handback("the built asset lock's outpoint", e)
            }
        }
        nativeFailure?.let { throw it }
        // Boxed inside the handback guard, so a failed allocation of the
        // returned value carries Rust's class too.
        readingPaidOutput("the top-up balance", handback) { balance }
    }

    /**
     * Resume the interrupted identity top-up [lock] to the identity it pays —
     * the caller names none, so a recovery cannot pay someone else's top-up
     * into one of this wallet's identities. Port of
     * `platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`
     * (packages/rs-platform-wallet-ffi/src/identity_registration_funded_with_signer.rs):
     * a bound top-up lock pays the wallet's identity at its registration
     * index, an unbound one the identity its row recorded
     * ([TrackedAssetLock.identityRecipient]). Returns the identity paid and
     * its proved new balance.
     *
     * A lock recording no identity ([TrackedAssetLock.identityRecipientUnassigned])
     * is refused with
     * [AssetLockRecipientUnknown][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockRecipientUnknown]:
     * assign it one with [assignTopUpRecipient] first. Rust decides which
     * locks it resumes; nothing is filtered here.
     *
     * Like [topUpExternalIdentityFromCore], a resume that completes after the
     * caller was cancelled still returns its result.
     */
    suspend fun resumeTopUpToRecordedRecipient(
        walletHandle: Long,
        lock: TrackedAssetLock,
        coreSignerHandle: Long,
    ): IdentityTopUpResult = gate.opReturningCompletedResult {
        resumeToRecordedRecipient(walletHandle, lock, coreSignerHandle, waitResultOut = null)
    }

    /**
     * [resumeTopUpToRecordedRecipient] with the evidence of its waits beside the identity paid
     * and its new balance: the same call, refusing, failing and succeeding exactly as it does,
     * and returned to a cancelled caller as it is. Port of Swift's
     * `ManagedPlatformWallet.resumeTopUpToRecordedRecipientWithWaitResult`. See
     * [IdentityCredits] for what a returned result and a thrown error mean.
     */
    suspend fun resumeTopUpToRecordedRecipientWithWaitResult(
        walletHandle: Long,
        lock: TrackedAssetLock,
        coreSignerHandle: Long,
    ): WalletWriteResult<IdentityTopUpResult> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val paid = resumeToRecordedRecipient(walletHandle, lock, coreSignerHandle, out)
        walletWriteResult(out, handback) { paid }
    }

    private fun resumeToRecordedRecipient(
        walletHandle: Long,
        lock: TrackedAssetLock,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): IdentityTopUpResult {
        val paid = mapNativeErrors {
            native.resumeTopUpToRecordedRecipient(
                walletHandle,
                lock.outpointTxid,
                lock.outpointVout,
                coreSignerHandle,
                waitResultOut,
            )
        }
        return readingPaidOutput("the identity top-up result", handback) {
            IdentityTopUpResult(paid.identityId, paid.newBalance)
        }
    }

    /**
     * Assign [identityId] (32 bytes) as the identity the unassigned unbound
     * top-up [lock] pays, as the user chose it — then resume it with
     * [resumeTopUpToRecordedRecipient]. Port of
     * `platform_wallet_assign_identity_top_up_recipient`
     * (packages/rs-platform-wallet-ffi/src/identity_registration_funded_with_signer.rs).
     *
     * The assignment is permanent. Rust looks the identity up on Platform
     * first: one Platform does not know is
     * [DashSdkError.NotFound][org.dashfoundation.dashsdk.errors.DashSdkError.NotFound],
     * a lookup Platform could not answer is
     * [IdentityLookupFailed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.IdentityLookupFailed],
     * and nothing is assigned. A lock already recording another identity is
     * [AssetLockRecipientMismatch][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockRecipientMismatch];
     * the same identity again is a no-op. The persister records the identity
     * alone, and only once that commits can a resume pay it. A refusal
     * before that (the lookup, the mismatch, the acknowledgement) stores
     * nothing. Any other failure, or a cancellation while the native call
     * runs, may come after the identity was stored: re-read the tracked lock
     * ([TrackedAssetLock.identityRecipient]) before offering another
     * identity. Retrying the same identity is always safe.
     *
     * A lock that records no recipient was not built with one (it was
     * rebuilt from the chain or recovered from a stored record), so Platform
     * may already have used it, whatever its status, and the wallet cannot
     * tell. Assigning such a lock needs [acknowledgeUnknownConsumption]: a
     * host sets it only after telling the user the lock may already be
     * spent; without it the call is
     * [AssetLockConsumptionUnknown][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockConsumptionUnknown]
     * and nothing is assigned. That covers both a lock flagged
     * [TrackedAssetLock.identityRecipientUnassigned] (a live status) and an
     * unflagged one at status `RECOVERED_FROM_CHAIN`, which every past top-up
     * rebuilt from the seed carries and which Platform has most likely used.
     * Re-assigning the identity the lock already records needs no
     * acknowledgement. Platform uses an outpoint once: if it already used
     * this one, the resume is refused there with
     * [AssetLockAlreadyConsumed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockAlreadyConsumed],
     * so the acknowledgement risks no second payment, only the user's choice
     * of identity. It has no default, so no caller passes it without
     * deciding.
     */
    suspend fun assignTopUpRecipient(
        walletHandle: Long,
        lock: TrackedAssetLock,
        identityId: ByteArray,
        acknowledgeUnknownConsumption: Boolean,
    ): Unit = gate.op {
        require(identityId.size == 32) {
            "identityId must be exactly 32 bytes, got ${identityId.size}"
        }
        mapNativeErrors {
            native.assignTopUpRecipient(
                walletHandle,
                lock.outpointTxid,
                lock.outpointVout,
                identityId,
                acknowledgeUnknownConsumption,
            )
        }
    }
}

/**
 * This failure, with [secondary] attached as suppressed where that is safe:
 * never on a shared prepared error ([DashSdkError.isPrepared], whose
 * diagnostics would leak into later calls), and never at the cost of this
 * failure, which is returned even if attaching it fails.
 */
private fun Throwable.withBestEffortSuppressed(secondary: Throwable): Throwable {
    if (this is DashSdkError && DashSdkError.isPrepared(this)) return this
    try {
        addSuppressed(secondary)
    } catch (_: Throwable) {
        // The primary failure matters; the diagnostic does not.
    }
    return this
}
