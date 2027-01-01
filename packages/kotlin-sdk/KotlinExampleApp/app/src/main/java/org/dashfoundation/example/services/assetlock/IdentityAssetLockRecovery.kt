package org.dashfoundation.example.services.assetlock

import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.toHex

/** Pure presentation filtering; Rust remains the recovery state machine. */
object IdentityAssetLockRecovery {
    fun registrations(rows: List<TrackedAssetLock>): List<TrackedAssetLock> =
        rows.filter { it.fundingType == TrackedAssetLock.FundingType.IDENTITY_REGISTRATION }

    /**
     * Top-up locks a resume pays: bound ones for the selected identity, and
     * unbound ones recording an identity. A resume
     * (`IdentityCredits.resumeTopUpToRecordedRecipient`) pays the identity
     * the lock is for — an unbound lock's recorded recipient, which may be
     * someone else's identity — so the screen's identity is never passed.
     */
    fun topUps(
        rows: List<TrackedAssetLock>,
        selectedIdentityIndex: Int,
    ): List<TrackedAssetLock> =
        rows.filter {
            (it.fundingType == TrackedAssetLock.FundingType.IDENTITY_TOP_UP &&
                it.registrationIndex == selectedIdentityIndex) ||
                (it.fundingType == TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND &&
                    it.identityRecipient != null)
        }

    /**
     * Unbound top-up locks recording no identity: no resume pays them (it
     * fails with `AssetLockRecipientUnknown`, code 89), so they are listed
     * apart, for the user to assign an identity first. That covers the
     * ones Rust flags `identity_recipient_unassigned` and a restored
     * `RECOVERED_FROM_CHAIN` lock, which Rust does not flag because the
     * chain may already have consumed it; either way the assignment needs
     * the "may already be spent" acknowledgement.
     */
    fun unassignedTopUps(rows: List<TrackedAssetLock>): List<TrackedAssetLock> =
        rows.filter {
            it.fundingType == TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND &&
                it.identityRecipient == null
        }

    /**
     * The lock a reloaded list starts with: [wanted], the one the user chose or
     * a failure holds, and none when it is not among [rows], so a resume never
     * pays with another lock than the one asked for. Without [wanted] the first.
     */
    fun preselect(rows: List<TrackedAssetLock>, wanted: AssetLockBuiltOutPoint?): TrackedAssetLock? =
        if (wanted == null) {
            rows.firstOrNull()
        } else {
            rows.firstOrNull { PaymentFailure.outPoint(it.outpointTxid, it.outpointVout) == wanted }
        }

    /** Resume-only dispatch: callers cannot accidentally select a fresh-funding operation. */
    suspend fun <T> submitRegistrationResume(
        lock: TrackedAssetLock,
        resume: suspend (TrackedAssetLock) -> T,
    ): T = resume(lock)

    /** Resume-only dispatch: callers cannot accidentally select a fresh-funding operation. */
    suspend fun <T> submitTopUpResume(
        lock: TrackedAssetLock,
        resume: suspend (TrackedAssetLock) -> T,
    ): T = resume(lock)

    /** Display-only; submission passes the snapshot's original bytes/vout. */
    fun label(lock: TrackedAssetLock): String =
        lock.outpointTxid.reversedArray().toHex().take(8) +
            ":${lock.outpointVout} · ${lock.status.name.lowercase().replace('_', ' ')}" +
            (lock.identityRecipient?.let { " → " + it.toHex().take(8) } ?: "")
}
