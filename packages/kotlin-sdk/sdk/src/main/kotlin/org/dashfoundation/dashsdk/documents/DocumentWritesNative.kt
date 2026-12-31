package org.dashfoundation.dashsdk.documents

import org.dashfoundation.dashsdk.ffi.TransactionsNative

/**
 * The JNI calls behind the document writes of [DocumentTransactions] that hand out the evidence
 * of their waits, as one seam so unit tests can stand in for the native library, which JVM tests
 * never load. Production uses [Jni]. Each returns a value and takes `waitResultOut`, null for no
 * evidence or a one-element array that receives the text (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface DocumentWritesNative {
    /** Purchase and set price: [purchase] picks the export. */
    fun price(
        purchase: Boolean, walletHandle: Long, actorId: ByteArray, contractId: ByteArray, documentType: String,
        documentId: ByteArray, price: Long, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun create(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, propertiesJson: String,
        maxContestFund: Long, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun replace(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
        propertiesJson: String, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun delete(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
        signerHandle: Long, waitResultOut: Array<String?>?,
    ): ByteArray

    fun eraseAndObserve(
        walletHandle: Long, submittingIdentityId: ByteArray, contractId: ByteArray, documentType: String,
        documentId: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun transfer(
        walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
        recipientId: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    /** [TransactionsNative]'s exports. */
    object Jni : DocumentWritesNative {
        override fun price(
            purchase: Boolean, walletHandle: Long, actorId: ByteArray, contractId: ByteArray, documentType: String,
            documentId: ByteArray, price: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = if (purchase) {
            TransactionsNative.documentPurchase(
                walletHandle, actorId, contractId, documentType, documentId, price, signerHandle, waitResultOut,
            )
        } else {
            TransactionsNative.documentSetPrice(
                walletHandle, actorId, contractId, documentType, documentId, price, signerHandle, waitResultOut,
            )
        }

        override fun create(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, propertiesJson: String,
            maxContestFund: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = TransactionsNative.documentCreate(
            walletHandle, ownerId, contractId, documentType, propertiesJson, maxContestFund, signerHandle, waitResultOut,
        )

        override fun replace(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            propertiesJson: String, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = TransactionsNative.documentReplace(
            walletHandle, ownerId, contractId, documentType, documentId, propertiesJson, signerHandle, waitResultOut,
        )

        override fun delete(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = TransactionsNative.documentDelete(
            walletHandle, ownerId, contractId, documentType, documentId, signerHandle, waitResultOut,
        )

        override fun eraseAndObserve(
            walletHandle: Long, submittingIdentityId: ByteArray, contractId: ByteArray, documentType: String,
            documentId: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = TransactionsNative.documentEraseAndObserve(
            walletHandle, submittingIdentityId, contractId, documentType, documentId, signerHandle, waitResultOut,
        )

        override fun transfer(
            walletHandle: Long, ownerId: ByteArray, contractId: ByteArray, documentType: String, documentId: ByteArray,
            recipientId: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = TransactionsNative.documentTransfer(
            walletHandle, ownerId, contractId, documentType, documentId, recipientId, signerHandle, waitResultOut,
        )
    }
}
