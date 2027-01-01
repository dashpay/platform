package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.BlobReader
import org.dashfoundation.dashsdk.ffi.UnfinishedAssetLocksNative
import org.dashfoundation.dashsdk.persistence.makeOutpoint
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint

// The asset locks for an identity's registration or top-up that a wallet has
// not finished. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWalletUnfinishedAssetLocks.swift`,
// kept in its own file as there. Which locks are listed, what takes each one
// further and which one may be acknowledged are `platform-wallet`'s; these
// functions copy values.

/**
 * An asset lock for an identity's registration or top-up that nothing says
 * Platform used up, with what takes it further. Every field is Rust's. Port of
 * Swift's `UnfinishedAssetLock`.
 *
 * A resume takes the [TrackedAssetLock] of the same outpoint, which
 * [PlatformWalletManager.trackedIdentityRecoveryAssetLocks] lists.
 *
 * @property status with [TrackedAssetLock.Status.RECOVERED_FROM_CHAIN]
 *   Platform may have used the lock, and no read has proved yet whether it did.
 * @property acknowledged the user agreed to pay with a new lock although this
 *   one is unfinished ([acknowledgeUnfinishedAssetLock]), so it refuses no new
 *   payment until the wallet is loaded again.
 */
data class UnfinishedAssetLock(
    val outPoint: AssetLockBuiltOutPoint,
    val fundingType: TrackedAssetLock.FundingType,
    val status: TrackedAssetLock.Status,
    val amountDuffs: Long,
    val action: Action,
    val acknowledged: Boolean = false,
) {
    /** What takes the lock further, as Rust decided it. */
    sealed interface Action {
        /**
         * Resume the registration at [identityIndex] with
         * [org.dashfoundation.dashsdk.identity.IdentityRegistration.resumeWithExistingAssetLock].
         * When the lock already registered its identity, the resume returns
         * that one and sends nothing.
         *
         * For a lock rebuilt from the chain, whose slot is not known, it is
         * the lowest slot the wallet has free, the same for several such
         * locks: read the list again before each resume.
         */
        data class RegisterIdentity(val identityIndex: Int) : Action

        /**
         * Nothing: another identity is at [identityIndex], the slot the lock
         * registers. Do not resume it: Platform would refuse the registration
         * and charge the lock for it.
         */
        data class RegistrationSlotTaken(val identityIndex: Int) : Action

        /**
         * Resume the top-up, which pays [identityId] (32 bytes), with
         * [org.dashfoundation.dashsdk.credits.IdentityCredits.resumeTopUpToRecordedRecipient].
         */
        class TopUpIdentity(val identityId: ByteArray) : Action {
            override fun equals(other: Any?): Boolean =
                other is TopUpIdentity && identityId.contentEquals(other.identityId)

            override fun hashCode(): Int = identityId.contentHashCode()

            override fun toString(): String =
                "TopUpIdentity(${identityId.joinToString("") { "%02x".format(it) }})"
        }

        /**
         * Load the identity at [identityIndex] first: the lock tops it up, and
         * the wallet does not hold it.
         */
        data class LoadIdentity(val identityIndex: Int) : Action

        /**
         * Assign the identity the top-up pays first, with
         * [org.dashfoundation.dashsdk.credits.IdentityCredits.assignTopUpRecipient]:
         * the lock records none.
         */
        data object AssignRecipient : Action
    }
}

/**
 * What a refresh of the unfinished asset locks got no answer about. Both are 0
 * when Platform answered for every lock. Port of Swift's
 * `UnfinishedAssetLocksRefresh`.
 *
 * @property readFailed locks whose read failed, for a reason that can pass,
 *   such as no connection.
 * @property notServed locks whose state the network does not serve yet: its
 *   protocol version is below 16.
 */
data class UnfinishedAssetLocksRefresh(val readFailed: Long, val notServed: Long)

/**
 * The wallet's unfinished asset locks for an identity's registration or
 * top-up, in the order of their outpoints, each with what takes it further.
 * Reads only what the wallet holds: call [refreshUnfinishedAssetLocks] first to
 * leave out the ones Platform has used. Port of Swift's
 * `ManagedPlatformWallet.unfinishedAssetLocks()`.
 *
 * A lock that a registration or top-up running in this process is paying with
 * is listed too, so an app leaves out the ones it is running.
 *
 * @throws DashSdkError.SerializationError for a row this build cannot read,
 *   rather than leaving a lock out silently.
 */
suspend fun ManagedPlatformWallet.unfinishedAssetLocks(): List<UnfinishedAssetLock> = gate.op {
    decodeUnfinishedAssetLocks(mapNativeErrors { UnfinishedAssetLocksNative.unfinishedAssetLocks(handle) })
}

/**
 * Ask Platform about every unfinished asset lock of the wallet and store what
 * it proves: a used one leaves the list, and a
 * [TrackedAssetLock.Status.RECOVERED_FROM_CHAIN] one that still holds value
 * becomes [TrackedAssetLock.Status.CHAIN_LOCKED]. It sends no transition and
 * needs no signer, so a used registration lock whose identity the wallet does
 * not hold stays listed: its resume takes the identity in. Port of Swift's
 * `ManagedPlatformWallet.refreshUnfinishedAssetLocks()`.
 *
 * It waits for the network, for as long as the SDK's timeouts when Platform
 * does not answer, and a closing manager waits for it. A count in the result
 * means that Platform gave no answer for that many locks, which stay as they
 * were.
 */
suspend fun ManagedPlatformWallet.refreshUnfinishedAssetLocks(): UnfinishedAssetLocksRefresh = gate.op {
    val (readFailed, notServed) = mapNativeErrors {
        UnfinishedAssetLocksNative.refreshUnfinishedAssetLocks(handle)
    }
    UnfinishedAssetLocksRefresh(readFailed = readFailed, notServed = notServed)
}

/**
 * Record that the user agreed to pay with a new asset lock although the one at
 * [outPoint] is unfinished: a new registration or top-up is then no longer
 * refused for this lock ([DashSdkError.PlatformWallet.UnfinishedAssetLocks]).
 * Port of Swift's `ManagedPlatformWallet.acknowledgeUnfinishedAssetLock(outPoint:)`.
 *
 * When the lock executes after all, both pay, so call this only after a warning
 * that names it. The lock stays listed, with [UnfinishedAssetLock.acknowledged]
 * set, and can still be resumed. It holds for this lock only, until the wallet
 * is loaded again; nothing is stored or sent. An agreement Rust recorded is
 * reported even when the caller was cancelled meanwhile.
 *
 * The errors, with nothing recorded. The first two need opposite answers from
 * the app:
 *
 * @throws DashSdkError.PlatformWallet.AssetLockNotTracked pass over this lock
 *   and go on. The wallet does not track it, or no refusal has named it since
 *   it was built or the wallet was loaded: the warning was about an earlier
 *   lock at this outpoint. The new payment is refused again when this one
 *   stands against it.
 * @throws DashSdkError.PlatformWallet.AssetLockAlreadyConsumed stop, do not
 *   pay. The lock was used meanwhile, so its payment may have gone through, and
 *   the wallet no longer refuses a new one beside it. Tell the user, and pay
 *   only when they confirm again. The lock keeps throwing this, so pass over it
 *   then.
 * @throws DashSdkError when the lock funds no registration or top-up of an
 *   identity (`ErrorInvalidParameter`, native code 2).
 */
suspend fun ManagedPlatformWallet.acknowledgeUnfinishedAssetLock(outPoint: AssetLockBuiltOutPoint) {
    gate.opReturningCompletedResult {
        mapNativeErrors {
            UnfinishedAssetLocksNative.acknowledgeUnfinishedAssetLock(handle, outPoint.txid, outPoint.vout)
        }
    }
}

/** The BLOB of `UnfinishedAssetLocksNative.unfinishedAssetLocks` as values, in its order. */
internal fun decodeUnfinishedAssetLocks(blob: ByteArray): List<UnfinishedAssetLock> {
    val reader = BlobReader(blob, "unfinished asset locks")
    val count = reader.count()
    val rows = ArrayList<UnfinishedAssetLock>(count)
    repeat(count) { rows.add(reader.unfinishedAssetLock()) }
    reader.finish()
    return rows
}

/** One row in the layout `unfinished_asset_locks.rs` documents for `encode_rows`. */
private fun BlobReader.unfinishedAssetLock(): UnfinishedAssetLock {
    val txid = fixed(32)
    val vout = u32().toInt()
    val fundingType = u32()
    val status = u32()
    val amountDuffs = u64()
    val actionRaw = u32()
    val identityIndex = u32().toInt()
    val identityId = fixed(32)
    val acknowledged = u8() != 0
    return UnfinishedAssetLock(
        outPoint = AssetLockBuiltOutPoint.fromRawBytes(makeOutpoint(txid, vout)),
        fundingType = TrackedAssetLock.FundingType.entries.firstOrNull { it.raw.toLong() == fundingType }
            ?: throw unknown("funding type", fundingType),
        status = TrackedAssetLock.Status.entries.firstOrNull { it.raw.toLong() == status }
            ?: throw unknown("status", status),
        amountDuffs = amountDuffs,
        action = when (actionRaw) {
            0L -> UnfinishedAssetLock.Action.RegisterIdentity(identityIndex)
            1L -> UnfinishedAssetLock.Action.RegistrationSlotTaken(identityIndex)
            2L -> UnfinishedAssetLock.Action.TopUpIdentity(identityId)
            3L -> UnfinishedAssetLock.Action.LoadIdentity(identityIndex)
            4L -> UnfinishedAssetLock.Action.AssignRecipient
            else -> throw unknown("action", actionRaw)
        },
        acknowledged = acknowledged,
    )
}

private fun unknown(what: String, raw: Long) =
    DashSdkError.SerializationError("Unknown unfinished asset lock $what $raw")
