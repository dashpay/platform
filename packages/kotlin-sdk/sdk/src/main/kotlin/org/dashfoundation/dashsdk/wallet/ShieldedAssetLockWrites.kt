package org.dashfoundation.dashsdk.wallet

import java.util.UUID
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceOf
import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.AssetLockBuiltBridge
import org.dashfoundation.dashsdk.ffi.FundingNative
import org.dashfoundation.dashsdk.ffi.SeedPoolProgressBridge
import org.dashfoundation.dashsdk.ffi.WalletDrainNative

// The bodies the shielded writes that hold an asset lock share with their `...WithWaitResult`
// twin: the funding of the shielded pool from an asset lock, its resume, the seed of the pool and
// the wallet drain. Each is the plain form's call; the plain form asks for no evidence, its twin
// for it. They run inside the teardown gate their caller opens, so the checks, the native call
// and the reading of the result keep the order they had: a manager's handles are read after the
// arguments were checked. The CoinJoin drain shield has no twin: its evidence form waits on the
// bridging rule.

/**
 * The JNI calls of the shielded writes that hold an asset lock, one seam so unit tests can stand
 * in for the native library, which JVM tests never load. Production uses [Jni]. A write that
 * returns nothing takes `wantWaitResult` and returns the evidence text; the wallet drain, which
 * returns its packed outcome, takes `waitResultOut`, null for none or a one-element array that
 * receives the text (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface ShieldedAssetLockWritesNative {
    fun fundFromAssetLock(
        managerHandle: Long, walletId: ByteArray, fundingAccountIndex: Int, amountDuffs: Long,
        recipientRaw43: ByteArray, surplusOutput: ByteArray?, coreSignerHandle: Long,
        onAssetLockBuilt: AssetLockBuiltBridge?, wantWaitResult: Boolean,
    ): String?

    fun resumeFundFromAssetLock(
        managerHandle: Long, walletId: ByteArray, outPointTxid: ByteArray, outPointVout: Int,
        recipientRaw43: ByteArray, surplusOutput: ByteArray?, coreSignerHandle: Long, wantWaitResult: Boolean,
    ): String?

    fun seedPoolNotes(
        managerHandle: Long, walletId: ByteArray, account: Int, targetTotalNotes: Long, fundingAccountIndex: Int,
        coreSignerHandle: Long, progressBridge: SeedPoolProgressBridge?, wantWaitResult: Boolean,
    ): String?

    fun fundFromWalletDrain(
        managerHandle: Long, walletId: ByteArray, operationId: ByteArray, accountIndex: Int,
        recipientRaw43: ByteArray, minimumLockDuffs: Long, minimumRecipientCredits: Long, coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    /** [FundingNative]'s and [WalletDrainNative]'s exports. */
    object Jni : ShieldedAssetLockWritesNative {
        override fun fundFromAssetLock(
            managerHandle: Long, walletId: ByteArray, fundingAccountIndex: Int, amountDuffs: Long,
            recipientRaw43: ByteArray, surplusOutput: ByteArray?, coreSignerHandle: Long,
            onAssetLockBuilt: AssetLockBuiltBridge?, wantWaitResult: Boolean,
        ): String? = FundingNative.shieldedFundFromAssetLockV2(
            managerHandle, walletId, fundingAccountIndex, amountDuffs, recipientRaw43, surplusOutput,
            coreSignerHandle, onAssetLockBuilt, wantWaitResult,
        )

        override fun resumeFundFromAssetLock(
            managerHandle: Long, walletId: ByteArray, outPointTxid: ByteArray, outPointVout: Int,
            recipientRaw43: ByteArray, surplusOutput: ByteArray?, coreSignerHandle: Long, wantWaitResult: Boolean,
        ): String? = FundingNative.shieldedResumeFundFromAssetLockV2(
            managerHandle, walletId, outPointTxid, outPointVout, recipientRaw43, surplusOutput, coreSignerHandle,
            wantWaitResult,
        )

        override fun seedPoolNotes(
            managerHandle: Long, walletId: ByteArray, account: Int, targetTotalNotes: Long, fundingAccountIndex: Int,
            coreSignerHandle: Long, progressBridge: SeedPoolProgressBridge?, wantWaitResult: Boolean,
        ): String? = FundingNative.shieldedSeedPoolNotesV2(
            managerHandle, walletId, account, targetTotalNotes, fundingAccountIndex, coreSignerHandle,
            progressBridge, wantWaitResult,
        )

        override fun fundFromWalletDrain(
            managerHandle: Long, walletId: ByteArray, operationId: ByteArray, accountIndex: Int,
            recipientRaw43: ByteArray, minimumLockDuffs: Long, minimumRecipientCredits: Long, coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray = WalletDrainNative.fundFromWalletDrainV6(
            managerHandle, walletId, operationId, accountIndex, recipientRaw43, minimumLockDuffs,
            minimumRecipientCredits, coreSignerHandle, waitResultOut,
        )
    }
}

/** The body of `PlatformWalletManager.shieldedFundFromAssetLock` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedFundFromAssetLock(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    recipientRaw43: ByteArray,
    amountDuffs: Long,
    fundingAccountIndex: Int,
    surplusOutput: ByteArray?,
    onAssetLockBuilt: ((ManagedPlatformWallet.AssetLockBuiltOutPoint) -> Unit)?,
    wantWaitResult: Boolean,
    native: ShieldedAssetLockWritesNative,
): String? {
    require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
    require(fundingAccountIndex >= 0) {
        "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
    }
    val bridge = onAssetLockBuilt?.let { report ->
        AssetLockBuiltBridge { report(ManagedPlatformWallet.AssetLockBuiltOutPoint.fromRawBytes(it)) }
    }
    return mapNativeErrors {
        native.fundFromAssetLock(
            managerHandle, walletId, fundingAccountIndex, amountDuffs, recipientRaw43, surplusOutput,
            resolverHandle(), bridge, wantWaitResult,
        )
    }
}

/** The body of `PlatformWalletManager.shieldedResumeFundFromAssetLock` and its twin. */
@Suppress("LongParameterList")
internal fun sendShieldedResumeFundFromAssetLock(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    outPointTxid: ByteArray,
    outPointVout: Int,
    recipientRaw43: ByteArray,
    surplusOutput: ByteArray?,
    wantWaitResult: Boolean,
    native: ShieldedAssetLockWritesNative,
): String? {
    require(outPointTxid.size == 32) {
        "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
    }
    require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
    return mapNativeErrors {
        native.resumeFundFromAssetLock(
            managerHandle, walletId, outPointTxid, outPointVout, recipientRaw43, surplusOutput, resolverHandle(),
            wantWaitResult,
        )
    }
}

/**
 * The body of `PlatformWalletManager.seedShieldedPoolNotes` and its twin. Only the sign of
 * [targetTotalNotes] is checked here, before the unsigned cast: a target the pool already meets,
 * zero included, is the wallet's to answer, with a run that sends nothing.
 */
@Suppress("LongParameterList")
internal fun sendSeedShieldedPoolNotes(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    targetTotalNotes: Long,
    account: Int,
    fundingAccountIndex: Int,
    onProgress: ((batchIndex: Long, batchesTotalEstimate: Long, poolNotesNow: Long, target: Long) -> Unit)?,
    wantWaitResult: Boolean,
    native: ShieldedAssetLockWritesNative,
): String? {
    require(targetTotalNotes >= 0) {
        "targetTotalNotes must be non-negative, got $targetTotalNotes"
    }
    require(account >= 0) { "account must be non-negative, got $account" }
    require(fundingAccountIndex >= 0) {
        "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
    }
    val bridge = onProgress?.let { cb ->
        object : SeedPoolProgressBridge() {
            override fun onProgress(
                batchIndex: Long,
                batchesTotalEstimate: Long,
                poolNotesNow: Long,
                target: Long,
            ) = cb(batchIndex, batchesTotalEstimate, poolNotesNow, target)
        }
    }
    return mapNativeErrors {
        native.seedPoolNotes(
            managerHandle, walletId, account, targetTotalNotes, fundingAccountIndex, resolverHandle(), bridge,
            wantWaitResult,
        )
    }
}

/**
 * The part of a wallet drain that runs inside the teardown gate, for
 * `PlatformWalletManager.shieldedFundFromWalletDrain` and its twin: the checks, the native call
 * and the decoding of its packed outcome. The drain ran once the native call returned: an
 * outcome Kotlin cannot read carries Rust's handback class, whether decoding throws (the caller
 * returns it unresolved) or reports it (kept pending with any readable outpoint).
 */
@Suppress("LongParameterList")
internal fun runWalletDrain(
    managerHandle: Long,
    resolverHandle: () -> Long,
    walletId: ByteArray,
    operationId: UUID,
    fundingAccountIndex: Int,
    recipientRaw43: ByteArray,
    minimumLockDuffs: Long?,
    minimumRecipientCredits: Long?,
    waitResultOut: Array<String?>?,
    native: ShieldedAssetLockWritesNative,
): WalletDrainOutcome {
    require(walletId.size == 32) {
        "walletId must be exactly 32 bytes, got ${walletId.size}"
    }
    require(fundingAccountIndex >= 0) {
        "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
    }
    require(recipientRaw43.size == 43) {
        "recipientRaw43 must be exactly 43 bytes, got ${recipientRaw43.size}"
    }
    val packed = mapNativeErrors {
        native.fundFromWalletDrain(
            managerHandle,
            walletId,
            operationId.toWalletDrainOperationIdBytes(),
            fundingAccountIndex,
            recipientRaw43,
            minimumLockDuffs ?: 0L,
            minimumRecipientCredits ?: 0L,
            resolverHandle(),
            waitResultOut,
        )
    }
    return readingPaidOutput("the wallet drain outcome") {
        WalletDrainOutcome.decode(packed).withHandbackClass(::handbackFailure)
    }
}

/**
 * A wallet drain's [outcome] with the evidence its native call put into [waitResultOut], as the
 * drain's twin returns it. Which case returns which:
 *  - an outcome that carries an error: that outcome with no evidence, as the wallet writes
 *    evidence only for a drain that succeeded;
 *  - an outcome with no error: that outcome with its evidence as [walletWriteEvidenceOf] reads
 *    it, or with [WalletWriteEvidenceResult.NotWritten] (an object, so nothing is allocated for
 *    it) when the heap cannot hold the evidence;
 *  - when the heap cannot hold the pair itself: [prepared], the pair built before dispatch, a
 *    pending outcome carrying Rust's prepared handback failure and no evidence. The operation id
 *    is stored, so the host recovers the drain through its status read, as for the plain form.
 *    With none prepared, the [OutOfMemoryError] propagates.
 *
 * [pair] and [read] are replaced by tests to raise the [OutOfMemoryError]. Inline, so nothing is
 * allocated for them.
 */
internal inline fun walletDrainWithEvidence(
    outcome: WalletDrainOutcome,
    waitResultOut: Array<String?>,
    prepared: WalletDrainWithEvidence?,
    pair: (WalletDrainOutcome, WalletWriteEvidenceResult?) -> WalletDrainWithEvidence = ::WalletDrainWithEvidence,
    read: (String?) -> WalletWriteEvidenceResult = ::walletWriteEvidenceOf,
): WalletDrainWithEvidence =
    try {
        if (outcome.error != null) {
            pair(outcome, null)
        } else {
            val evidence = try {
                read(waitResultOut[0])
            } catch (oom: OutOfMemoryError) {
                WalletWriteEvidenceResult.NotWritten
            }
            pair(outcome, evidence)
        }
    } catch (oom: OutOfMemoryError) {
        prepared ?: throw oom
    }
