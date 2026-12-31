package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.P2pqkhNative
import org.dashfoundation.dashsdk.ffi.WalletManagerNative

// The bodies the Platform address writes with an evidence form share with their plain form:
// the funding and the resume to this wallet's typed destinations, the resume to the recipients
// a lock recorded, the refund of an external funding the network can no longer pay, and the
// withdrawal within a fee limit. Each is the plain form's call; the plain form passes no slot,
// its `...WithWaitResult` twin one of one element. They run inside the gate their caller opens,
// so the checks, the native call and the reading of the changeset keep the order they had: a
// wallet's handle is read after the arguments were checked, so a bad argument is refused as such
// even on a closed wallet.

/**
 * The JNI calls of the Platform address writes that hand out the evidence of their waits, one
 * seam so unit tests can stand in for the native library, which JVM tests never load.
 * Production uses [Jni]. Each takes `waitResultOut`, null for no evidence or a one-element
 * array that receives the text (`rs-unified-sdk-jni/src/wait_result.rs`), and returns the
 * changeset blob.
 */
@Suppress("LongParameterList")
internal interface PlatformAddressWritesNative {
    fun fundFromAssetLockToDestinations(
        walletHandle: Long, amountDuffs: Long, hasMaxFeeDuffs: Boolean, maxFeeDuffs: Long, accountIndex: Int,
        platformAccountIndex: Int, recipientsBlob: ByteArray, signerHandle: Long, coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    fun resumeFundFromAssetLockToDestinations(
        walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, platformAccountIndex: Int,
        recipientsBlob: ByteArray, signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
    ): ByteArray

    fun resumeFundFromAssetLockToRecordedRecipients(
        walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, signerHandle: Long, coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    fun refundUnpayableExternalFunding(
        walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, confirmedRecipientsBlob: ByteArray,
        signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
    ): ByteArray

    fun withdrawWithinFeeLimit(
        walletHandle: Long, accountIndex: Int, coreAddress: String, coreFeePerByte: Int, maxFeeCredits: Long,
        signerHandle: Long, resolverHandle: Long, waitResultOut: Array<String?>?,
    ): ByteArray

    /** [WalletManagerNative]'s and [P2pqkhNative]'s exports. */
    object Jni : PlatformAddressWritesNative {
        override fun fundFromAssetLockToDestinations(
            walletHandle: Long, amountDuffs: Long, hasMaxFeeDuffs: Boolean, maxFeeDuffs: Long, accountIndex: Int,
            platformAccountIndex: Int, recipientsBlob: ByteArray, signerHandle: Long, coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray = WalletManagerNative.walletFundFromAssetLockTyped(
            walletHandle = walletHandle,
            amountDuffs = amountDuffs,
            hasMaxFeeDuffs = hasMaxFeeDuffs,
            maxFeeDuffs = maxFeeDuffs,
            accountIndex = accountIndex,
            platformAccountIndex = platformAccountIndex,
            recipientsBlob = recipientsBlob,
            signerHandle = signerHandle,
            coreSignerHandle = coreSignerHandle,
            waitResultOut = waitResultOut,
        )

        override fun resumeFundFromAssetLockToDestinations(
            walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, platformAccountIndex: Int,
            recipientsBlob: ByteArray, signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = WalletManagerNative.walletResumeFundFromAssetLockTyped(
            walletHandle = walletHandle,
            outPointTxid = outPointTxid,
            outPointVout = outPointVout,
            platformAccountIndex = platformAccountIndex,
            recipientsBlob = recipientsBlob,
            signerHandle = signerHandle,
            coreSignerHandle = coreSignerHandle,
            waitResultOut = waitResultOut,
        )

        override fun resumeFundFromAssetLockToRecordedRecipients(
            walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, signerHandle: Long, coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray = WalletManagerNative.walletResumeFundFromAssetLockToRecordedRecipients(
            walletHandle = walletHandle,
            outPointTxid = outPointTxid,
            outPointVout = outPointVout,
            signerHandle = signerHandle,
            coreSignerHandle = coreSignerHandle,
            waitResultOut = waitResultOut,
        )

        override fun refundUnpayableExternalFunding(
            walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, confirmedRecipientsBlob: ByteArray,
            signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = WalletManagerNative.walletRefundUnpayableExternalFunding(
            walletHandle = walletHandle,
            outPointTxid = outPointTxid,
            outPointVout = outPointVout,
            confirmedRecipientsBlob = confirmedRecipientsBlob,
            signerHandle = signerHandle,
            coreSignerHandle = coreSignerHandle,
            waitResultOut = waitResultOut,
        )

        override fun withdrawWithinFeeLimit(
            walletHandle: Long, accountIndex: Int, coreAddress: String, coreFeePerByte: Int, maxFeeCredits: Long,
            signerHandle: Long, resolverHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = P2pqkhNative.withdrawWithinFeeLimit(
            walletHandle, accountIndex, coreAddress, coreFeePerByte, maxFeeCredits, signerHandle, resolverHandle,
            waitResultOut,
        )
    }
}

/** The changeset of a paid address write: Rust's handback failure when it cannot be read. */
private fun paidChangeset(blob: ByteArray): List<ManagedPlatformWallet.UpdatedBalance> =
    readingPaidOutput("the address changeset") { decodeChangesetRows(blob) }

/** The body [ManagedPlatformWallet.fundFromAssetLockToDestinations] and its twin share. */
@Suppress("LongParameterList")
internal fun sendAddressFundingToDestinations(
    walletHandle: () -> Long,
    amountDuffs: Long,
    fundingAccountIndex: Int,
    platformAccountIndex: Int,
    destinations: List<PlatformAddressDestinationFunding>,
    signerHandle: Long,
    coreSignerHandle: Long,
    maxFeeDuffs: Long?,
    waitResultOut: Array<String?>?,
    native: PlatformAddressWritesNative,
): List<ManagedPlatformWallet.UpdatedBalance> {
    require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
    require(fundingAccountIndex >= 0) {
        "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
    }
    require(platformAccountIndex >= 0) {
        "platformAccountIndex must be non-negative, got $platformAccountIndex"
    }
    val blob = mapNativeErrors {
        native.fundFromAssetLockToDestinations(
            walletHandle = walletHandle(),
            amountDuffs = amountDuffs,
            hasMaxFeeDuffs = maxFeeDuffs != null,
            maxFeeDuffs = maxFeeDuffs ?: 0L,
            accountIndex = fundingAccountIndex,
            platformAccountIndex = platformAccountIndex,
            recipientsBlob = encodeDestinationFundings(destinations),
            signerHandle = signerHandle,
            coreSignerHandle = coreSignerHandle,
            waitResultOut = waitResultOut,
        )
    }
    return paidChangeset(blob)
}

/** The body [ManagedPlatformWallet.resumeFundFromAssetLockToDestinations] and its twin share. */
@Suppress("LongParameterList")
internal fun sendResumedAddressFundingToDestinations(
    walletHandle: () -> Long,
    outPointTxid: ByteArray,
    outPointVout: Int,
    platformAccountIndex: Int,
    destinations: List<PlatformAddressDestinationFunding>,
    signerHandle: Long,
    coreSignerHandle: Long,
    waitResultOut: Array<String?>?,
    native: PlatformAddressWritesNative,
): List<ManagedPlatformWallet.UpdatedBalance> {
    requireOutPoint(outPointTxid, outPointVout)
    require(platformAccountIndex >= 0) {
        "platformAccountIndex must be non-negative, got $platformAccountIndex"
    }
    val blob = mapNativeErrors {
        native.resumeFundFromAssetLockToDestinations(
            walletHandle = walletHandle(),
            outPointTxid = outPointTxid,
            outPointVout = outPointVout,
            platformAccountIndex = platformAccountIndex,
            recipientsBlob = encodeDestinationFundings(destinations),
            signerHandle = signerHandle,
            coreSignerHandle = coreSignerHandle,
            waitResultOut = waitResultOut,
        )
    }
    return paidChangeset(blob)
}

/** The body [ManagedPlatformWallet.resumeFundFromAssetLockToRecordedRecipients] and its twin share. */
@Suppress("LongParameterList")
internal fun sendResumeToRecordedRecipients(
    walletHandle: () -> Long,
    outPointTxid: ByteArray,
    outPointVout: Int,
    signerHandle: Long,
    coreSignerHandle: Long,
    waitResultOut: Array<String?>?,
    native: PlatformAddressWritesNative,
): List<ManagedPlatformWallet.UpdatedBalance> {
    requireOutPoint(outPointTxid, outPointVout)
    val blob = mapNativeErrors {
        native.resumeFundFromAssetLockToRecordedRecipients(
            walletHandle = walletHandle(),
            outPointTxid = outPointTxid,
            outPointVout = outPointVout,
            signerHandle = signerHandle,
            coreSignerHandle = coreSignerHandle,
            waitResultOut = waitResultOut,
        )
    }
    return paidChangeset(blob)
}

/**
 * The body [ManagedPlatformWallet.refundUnpayableExternalFunding] and its twin share. The
 * changeset lists P2PKH addresses only, so a refund's is empty and is not read.
 */
@Suppress("LongParameterList")
internal fun sendExternalFundingRefund(
    walletHandle: () -> Long,
    outPointTxid: ByteArray,
    outPointVout: Int,
    confirmedRecipients: List<PlatformAddressDestinationFunding>,
    signerHandle: Long,
    coreSignerHandle: Long,
    waitResultOut: Array<String?>?,
    native: PlatformAddressWritesNative,
) {
    requireOutPoint(outPointTxid, outPointVout)
    mapNativeErrors {
        native.refundUnpayableExternalFunding(
            walletHandle = walletHandle(),
            outPointTxid = outPointTxid,
            outPointVout = outPointVout,
            confirmedRecipientsBlob = encodeDestinationFundings(confirmedRecipients),
            signerHandle = signerHandle,
            coreSignerHandle = coreSignerHandle,
            waitResultOut = waitResultOut,
        )
    }
}

/**
 * The body of [withdrawWithP2pqkh] within a fee limit and its twin share. [signerHandle] and
 * [resolverHandle] are the manager's, read by the caller inside the gate.
 */
@Suppress("LongParameterList")
internal fun sendWithdrawalWithinFeeLimit(
    walletHandle: Long,
    accountIndex: Int,
    coreAddress: String,
    coreFeePerByte: Int,
    maxFeeCredits: Long,
    signerHandle: Long,
    resolverHandle: Long,
    waitResultOut: Array<String?>?,
    native: PlatformAddressWritesNative,
): List<ManagedPlatformWallet.UpdatedBalance> {
    val blob = mapNativeErrors {
        native.withdrawWithinFeeLimit(
            walletHandle, accountIndex, coreAddress, coreFeePerByte, maxFeeCredits, signerHandle, resolverHandle,
            waitResultOut,
        )
    }
    return paidChangeset(blob)
}

private fun requireOutPoint(outPointTxid: ByteArray, outPointVout: Int) {
    require(outPointTxid.size == 32) {
        "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
    }
    require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
}
