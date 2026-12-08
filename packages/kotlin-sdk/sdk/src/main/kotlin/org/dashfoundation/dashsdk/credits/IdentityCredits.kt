package org.dashfoundation.dashsdk.credits

import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationCredit
import org.dashfoundation.dashsdk.wallet.encodeDestinationCredits
import org.dashfoundation.dashsdk.wallet.op
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.CreditsNative
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock

internal fun interface ResumeTopUpNativeCall {
    fun call(
        walletHandle: Long,
        outpointTxid: ByteArray,
        outpointVout: Int,
        identityId: ByteArray,
        coreSignerHandle: Long,
        consumeInvitationVoucher: Boolean,
    ): Long
}

internal fun interface AddressTopUpNativeCall {
    fun call(
        walletHandle: Long,
        identityId: ByteArray,
        inputsBlob: ByteArray,
        signerHandle: Long,
    ): Long
}

/** The JNI call behind [IdentityCredits.transferToDestinations]. */
internal fun interface DestinationTransferNativeCall {
    fun call(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        outputsBlob: ByteArray,
        signerHandle: Long,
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
 */
class IdentityCredits internal constructor(
    private val gate: org.dashfoundation.dashsdk.wallet.TeardownGate? = null,
    private val resumeTopUpNative: ResumeTopUpNativeCall =
        ResumeTopUpNativeCall(CreditsNative::topUpIdentityWithExistingAssetLock),
    private val addressTopUpNative: AddressTopUpNativeCall =
        AddressTopUpNativeCall(CreditsNative::topUpIdentityFromAddresses),
    @Suppress("DEPRECATION")
    private val managedAddressTopUpNative: AddressTopUpNativeCall =
        AddressTopUpNativeCall(CreditsNative::topUpFromAddresses),
    private val destinationTransferNative: DestinationTransferNativeCall =
        DestinationTransferNativeCall(CreditsNative::transferCreditsToAddressesTyped),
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
    ): Long = gate.op {
        require(identityId.size == 32) {
            "identityId must be exactly 32 bytes, got ${identityId.size}"
        }
        require(
            lock.fundingType == TrackedAssetLock.FundingType.IDENTITY_TOP_UP ||
                lock.fundingType == TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND,
        ) {
            "top-up recovery requires funding type 1 or 2, got ${lock.fundingType.raw}"
        }
        mapNativeErrors {
            resumeTopUpNative.call(
                walletHandle = walletHandle,
                outpointTxid = lock.outpointTxid,
                outpointVout = lock.outpointVout,
                identityId = identityId,
                coreSignerHandle = coreSignerHandle,
                consumeInvitationVoucher = false,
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
    ): Long = gate.op {
        require(identityId.size == 32) {
            "identityId must be exactly 32 bytes, got ${identityId.size}"
        }
        require(outPointTxid.size == 32) {
            "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
        }
        require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
        mapNativeErrors {
            resumeTopUpNative.call(
                walletHandle = walletHandle,
                outpointTxid = outPointTxid,
                outpointVout = outPointVout,
                identityId = identityId,
                coreSignerHandle = coreSignerHandle,
                consumeInvitationVoucher = true,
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
    ) = gate.op {
        require(amount > 0) { "amount must be positive, got $amount" }
        mapNativeErrors {
            CreditsNative.transferCredits(
                walletHandle,
                fromIdentityId,
                toIdentityId,
                amount,
                signerHandle,
            )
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
    ) = gate.op {
        require(amount > 0) { "amount must be positive, got $amount" }
        mapNativeErrors {
            CreditsNative.withdrawCredits(
                walletHandle,
                identityId,
                amount,
                toAddress,
                signerHandle,
            )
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
            )
        }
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
     */
    suspend fun transferToAddresses(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        outputs: List<FundingInput>,
        signerHandle: Long,
    ): Long = gate.op {
        require(outputs.isNotEmpty()) { "outputs must not be empty" }
        mapNativeErrors {
            CreditsNative.transferCreditsToAddresses(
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
            )
        }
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
     */
    suspend fun topUpFromCore(
        walletHandle: Long,
        identityId: ByteArray,
        amountDuffs: Long,
        accountIndex: Int,
        coreSignerHandle: Long,
    ): Long = gate.op {
        require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        mapNativeErrors {
            CreditsNative.topUpIdentityFromCore(
                walletHandle,
                identityId,
                amountDuffs,
                accountIndex,
                coreSignerHandle,
            )
        }
    }
}
