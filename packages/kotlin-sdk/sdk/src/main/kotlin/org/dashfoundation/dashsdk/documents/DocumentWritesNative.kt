package org.dashfoundation.dashsdk.documents

import org.dashfoundation.dashsdk.ffi.TransactionsNative

/**
 * The JNI calls behind the document writes of [DocumentTransactions], as one seam so unit tests can stand in for the native library, which JVM tests
 * never load. Production uses [Jni]. Each but [deleteByValues] returns a value and takes `waitResultOut`, null for no
 * evidence or a one-element array that receives the text (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface DocumentWritesNative {
    /** Purchase and set price: [purchase] picks the export. */
    fun price(
        purchase: Boolean, walletHandle: Long, actorId: ByteArray, contractId: ByteArray, documentType: String,
        documentId: ByteArray, price: Long, actionFeeAgreement: String?, signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    fun create(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, propertiesJson: String,
        maxContestFund: Long, actionFeeAgreement: String?, signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    fun replace(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
        propertiesJson: String, actionFeeAgreement: String?, signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    fun delete(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
        actionFeeAgreement: String?, signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): ByteArray

    /** The one write here without an evidence form. */
    fun deleteByValues(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
        propertiesJson: String, actionFeeAgreement: String?, signerHandle: Long,
    ): ByteArray

    fun eraseAndObserve(
        walletHandle: Long, submittingIdentityId: ByteArray, contractId: ByteArray, documentType: String,
        documentId: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun transfer(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
        recipientId: ByteArray, actionFeeAgreement: String?, signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** [TransactionsNative]'s exports. */
    object Jni : DocumentWritesNative {
        override fun price(
            purchase: Boolean, walletHandle: Long, actorId: ByteArray, contractId: ByteArray, documentType: String,
            documentId: ByteArray, price: Long, actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String = if (purchase) {
            TransactionsNative.documentPurchaseV2(
                walletHandle, actorId, contractId, documentType, documentId, price, actionFeeAgreement,
                signerHandle, waitResultOut,
            )
        } else {
            TransactionsNative.documentSetPriceV2(
                walletHandle, actorId, contractId, documentType, documentId, price, actionFeeAgreement,
                signerHandle, waitResultOut,
            )
        }

        override fun create(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, propertiesJson: String,
            maxContestFund: Long, actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String = TransactionsNative.documentCreateV2(
            walletHandle, ownerId, contractId, documentType, propertiesJson, maxContestFund, actionFeeAgreement,
            signerHandle, waitResultOut,
        )

        override fun replace(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            propertiesJson: String, actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String = TransactionsNative.documentReplaceV2(
            walletHandle, ownerId, contractId, documentType, documentId, propertiesJson, actionFeeAgreement,
            signerHandle, waitResultOut,
        )

        override fun delete(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray = TransactionsNative.documentDeleteV2(
            walletHandle, ownerId, contractId, documentType, documentId, actionFeeAgreement,
            signerHandle, waitResultOut,
        )

        override fun deleteByValues(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            propertiesJson: String, actionFeeAgreement: String?, signerHandle: Long,
        ): ByteArray = TransactionsNative.documentDeleteByValuesV2(
            walletHandle, ownerId, contractId, documentType, documentId, propertiesJson, actionFeeAgreement,
            signerHandle,
        )

        override fun eraseAndObserve(
            walletHandle: Long, submittingIdentityId: ByteArray, contractId: ByteArray, documentType: String,
            documentId: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = TransactionsNative.documentEraseAndObserve(
            walletHandle, submittingIdentityId, contractId, documentType, documentId, signerHandle, waitResultOut,
        )

        override fun transfer(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            recipientId: ByteArray, actionFeeAgreement: String?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String = TransactionsNative.documentTransferV2(
            walletHandle, ownerId, contractId, documentType, documentId, recipientId, actionFeeAgreement,
            signerHandle, waitResultOut,
        )
    }
}
