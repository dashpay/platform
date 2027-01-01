package org.dashfoundation.dashsdk.documents

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteResult
import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.TransactionsNative

/**
 * Document purchase + set-price bridge — port of the document
 * state-transition slice of `ManagedPlatformWallet.swift`
 * (`purchaseDocument(...)`, driven by Swift `DocumentWithPriceView`). Thin
 * wrapper over [TransactionsNative]; no orchestration lives here (see
 * `packages/kotlin-sdk/CLAUDE.md`). Handles are supplied by the caller —
 * `PlatformWalletManager` owns the [signerHandle], `ManagedPlatformWallet`
 * owns the wallet handle.
 *
 * All ids are 32-byte canonical form; [contractId] / [documentId] /
 * [purchaserId] / [ownerId] must decode from base58 or hex before the call.
 *
 * Every write but [deleteByValues] has a `...WithWaitResult` twin, as Swift's
 * `ManagedPlatformWallet` has: the same call, refusing, failing and succeeding exactly as the
 * plain form does, that also hands back the evidence of its waits beside the value
 * ([WalletWriteResult]). The plain form asks for none and reads none.
 *
 * - A returned result means the write succeeded. A thrown error is the plain form's, and does
 *   not by itself mean that nothing was sent: read its payment class
 *   ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 *   [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) and resolve the
 *   wallet's pending operation
 *   ([pendingOperations][org.dashfoundation.dashsdk.wallet.pendingOperations]) before running the
 *   write again.
 * - An evidence with no steps means this call holds no result of a wait (an erase that submitted
 *   nothing). It never means that nothing was sent: the write's value, not its evidence, decides
 *   whether to try again.
 *
 * The native call cannot observe cancellation, so a write can complete after its caller was
 * cancelled. Every write, plain form and twin alike, then still returns its result to the
 * immediate caller
 * ([opReturningCompletedResult][org.dashfoundation.dashsdk.wallet.opReturningCompletedResult]);
 * the calling coroutine stays cancelled, so record the result before suspending again.
 *
 * Every write but the erase, which no document type charges for, takes an `actionFeeAgreement`:
 * what the signer agrees to pay in action fees (protocol version 14), from
 * [documentActionFeeQuote][org.dashfoundation.dashsdk.queries.Contracts.documentActionFeeQuote]
 * over the contract the user was shown. `null` agrees to nothing, and Platform then refuses the
 * write where the document type charges for it ([DocumentActionFeeAgreement]).
 */
class DocumentTransactions internal constructor(
    private val gate: org.dashfoundation.dashsdk.wallet.TeardownGate? = null,
    /** The JNI calls of the document writes with a twin; tests replace it. */
    private val native: DocumentWritesNative = DocumentWritesNative.Jni,
) {

    /**
     * Purchase for-sale [documentId] on [contractId]'s [documentType] for
     * [price] credits, with [purchaserId] as the buyer (and new owner) —
     * signed via [signerHandle] with the purchaser's AUTHENTICATION key the
     * Rust side selects for the document type. Mirrors Swift
     * `ManagedPlatformWallet.purchaseDocument`'s parameter order. Consensus
     * rejects a purchase where the buyer is the current owner — the caller's
     * UI gates against that self-buy case. [price] must be the document's own;
     * 0 buys one priced at 0, for the fees alone, where
     * [zeroPriceIsFree][org.dashfoundation.dashsdk.queries.ProtocolVersionInfo.zeroPriceIsFree]
     * is true.
     *
     * @return the confirmed document's canonical JSON (now owned by the
     *   purchaser; its 32-byte id is the `$id` field).
     */
    suspend fun purchase(
        walletHandle: Long,
        purchaserId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        price: Long,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): String = gate.opReturningCompletedResult {
        sendPurchase(
            walletHandle, purchaserId, contractId, documentType, documentId, price,
            signerHandle, actionFeeAgreement, null,
        )
    }

    /**
     * [purchase] with the evidence of its waits beside the document's JSON: the same call,
     * refusing, failing and succeeding exactly as it does. Its one step is
     * [WriteStep.DocumentPurchase][org.dashfoundation.dashsdk.batch.WriteStep.DocumentPurchase].
     * Port of Swift's `ManagedPlatformWallet.purchaseDocumentWithWaitResult`. See
     * [DocumentTransactions] for what a returned result, a thrown error and an evidence with no
     * steps mean.
     */
    suspend fun purchaseWithWaitResult(
        walletHandle: Long,
        purchaserId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        price: Long,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): WalletWriteResult<String> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val document = sendPurchase(
            walletHandle, purchaserId, contractId, documentType, documentId, price,
            signerHandle, actionFeeAgreement, out,
        )
        walletWriteResult(out) { document }
    }

    private fun sendPurchase(
        walletHandle: Long,
        purchaserId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        price: Long,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitResultOut: Array<String?>?,
    ): String {
        require(purchaserId.size == 32) { "purchaserId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        require(price >= 0) { "price must be non-negative, got $price" }
        return mapNativeErrors {
            native.price(
                true, walletHandle, purchaserId, contractId, documentType, documentId, price,
                actionFeeAgreement?.toJson(), signerHandle, waitResultOut,
            )
        }
    }

    /**
     * Set (update) the trade price of [documentId] on [contractId]'s
     * [documentType], owned by [ownerId], to [price] credits — signed via
     * [signerHandle] with the owner's AUTHENTICATION key the Rust side
     * selects for the document type. Mirrors the set-price flow behind Swift
     * `DocumentWithPriceView`.
     *
     * @return the confirmed document's canonical JSON (now carrying
     *   `$price`).
     */
    suspend fun setPrice(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        price: Long,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): String = gate.opReturningCompletedResult {
        sendSetPrice(
            walletHandle, ownerId, contractId, documentType, documentId, price,
            signerHandle, actionFeeAgreement, null,
        )
    }

    /**
     * [setPrice] with the evidence of its waits beside the document's JSON, as
     * [purchaseWithWaitResult]. Its one step is
     * [WriteStep.DocumentSetPrice][org.dashfoundation.dashsdk.batch.WriteStep.DocumentSetPrice].
     * Port of Swift's `ManagedPlatformWallet.setDocumentPriceWithWaitResult`.
     */
    suspend fun setPriceWithWaitResult(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        price: Long,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): WalletWriteResult<String> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val document = sendSetPrice(
            walletHandle, ownerId, contractId, documentType, documentId, price,
            signerHandle, actionFeeAgreement, out,
        )
        walletWriteResult(out) { document }
    }

    private fun sendSetPrice(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        price: Long,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitResultOut: Array<String?>?,
    ): String {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        require(price >= 0) { "price must be non-negative, got $price" }
        return mapNativeErrors {
            native.price(
                false, walletHandle, ownerId, contractId, documentType, documentId, price,
                actionFeeAgreement?.toJson(), signerHandle, waitResultOut,
            )
        }
    }

    /**
     * Create + broadcast a new document on [contractId]'s [documentType],
     * owned by [ownerId] — signed via [signerHandle]. Mirrors Swift
     * `ManagedPlatformWallet.createDocument` (driven by `CreateDocumentView`).
     * Like every document write here there is no key id:
     * `create_document_with_signer` selects an AUTHENTICATION + ECDSA key
     * satisfying the document type's security level from the wallet's
     * `IdentityManager`, so the key never crosses the FFI boundary.
     *
     * @param propertiesJson JSON object keyed by property name (byte-array
     *   fields as hex, identifier fields as base58); `"{}"` for a document
     *   type with no required properties.
     * @param maxContestFund the most, in credits, [ownerId] pays into the
     *   contest a contested document joins, and [ownerId] must hold it;
     *   `null` states the current fund to join, read just before signing. A document that joins no contest
     *   ignores it.
     * @return the confirmed document's canonical JSON (now owned by
     *   [ownerId]; its 32-byte id is the `$id` field).
     */
    suspend fun create(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        propertiesJson: String,
        signerHandle: Long,
        maxContestFund: Long? = null,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): String = gate.opReturningCompletedResult {
        sendCreate(
            walletHandle, ownerId, contractId, documentType, propertiesJson,
            signerHandle, maxContestFund, actionFeeAgreement, null,
        )
    }

    /**
     * [create] with the evidence of its waits beside the document's JSON, as
     * [purchaseWithWaitResult]. Port of Swift's `ManagedPlatformWallet.createDocumentWithWaitResult`.
     */
    suspend fun createWithWaitResult(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        propertiesJson: String,
        signerHandle: Long,
        maxContestFund: Long? = null,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): WalletWriteResult<String> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val document = sendCreate(
            walletHandle, ownerId, contractId, documentType, propertiesJson,
            signerHandle, maxContestFund, actionFeeAgreement, out,
        )
        walletWriteResult(out) { document }
    }

    private fun sendCreate(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        propertiesJson: String,
        signerHandle: Long,
        maxContestFund: Long?,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitResultOut: Array<String?>?,
    ): String {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(maxContestFund == null || maxContestFund >= 0) {
            "maxContestFund must be non-negative, got $maxContestFund"
        }
        return mapNativeErrors {
            native.create(
                walletHandle, ownerId, contractId, documentType, propertiesJson, maxContestFund ?: 0L,
                actionFeeAgreement?.toJson(), signerHandle, waitResultOut,
            )
        }
    }

    /**
     * Replace + broadcast the full property set of [documentId] on
     * [contractId]'s [documentType], owned by [ownerId] — signed via
     * [signerHandle] with the owner's AUTHENTICATION key the Rust side
     * selects for the document type. Mirrors Swift
     * `ManagedPlatformWallet.replaceDocument`. The document revision is
     * bumped on the Rust side; the caller does not pass a revision.
     * On a document type with permissions (protocol version 16) [ownerId] may
     * be an identity of the wallet that does not own the document: the write
     * is signed as it, and Platform judges the rules.
     *
     * @param propertiesJson the FULL replacement property object (byte-array
     *   fields as hex, identifier fields as base58), same encoding as
     *   [create].
     * @return the confirmed document's canonical JSON (its 32-byte id is the
     *   `$id` field).
     */
    suspend fun replace(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        propertiesJson: String,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): String = gate.opReturningCompletedResult {
        sendReplace(
            walletHandle, ownerId, contractId, documentType, documentId, propertiesJson,
            signerHandle, actionFeeAgreement, null,
        )
    }

    /**
     * [replace] with the evidence of its waits beside the document's JSON, as
     * [purchaseWithWaitResult]. Its one step is
     * [WriteStep.DocumentReplace][org.dashfoundation.dashsdk.batch.WriteStep.DocumentReplace].
     * Port of Swift's `ManagedPlatformWallet.replaceDocumentWithWaitResult`.
     */
    suspend fun replaceWithWaitResult(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        propertiesJson: String,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): WalletWriteResult<String> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val document = sendReplace(
            walletHandle, ownerId, contractId, documentType, documentId, propertiesJson,
            signerHandle, actionFeeAgreement, out,
        )
        walletWriteResult(out) { document }
    }

    private fun sendReplace(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        propertiesJson: String,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitResultOut: Array<String?>?,
    ): String {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        return mapNativeErrors {
            native.replace(
                walletHandle, ownerId, contractId, documentType, documentId, propertiesJson,
                actionFeeAgreement?.toJson(), signerHandle, waitResultOut,
            )
        }
    }

    /**
     * Delete + broadcast [documentId] on [contractId]'s [documentType],
     * owned by [ownerId] — signed via [signerHandle] with the owner's
     * AUTHENTICATION key the Rust side selects for the document type.
     * Mirrors Swift `ManagedPlatformWallet.deleteDocument`. Delete returns no
     * document body.
     * On a document type with permissions (protocol version 16) [ownerId] may
     * be an identity of the wallet that does not own the document: the write
     * is signed as it, and Platform judges the rules.
     *
     * @return the deleted document's 32-byte id, for confirmation.
     */
    suspend fun delete(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): ByteArray = gate.opReturningCompletedResult {
        sendDelete(walletHandle, ownerId, contractId, documentType, documentId, signerHandle, actionFeeAgreement, null)
    }

    /**
     * [delete] with the evidence of its waits beside the deleted document's id, as
     * [purchaseWithWaitResult]. Its one step is
     * [WriteStep.DocumentDelete][org.dashfoundation.dashsdk.batch.WriteStep.DocumentDelete].
     * Port of Swift's `ManagedPlatformWallet.deleteDocumentWithWaitResult` (the `documentId`
     * form).
     */
    suspend fun deleteWithWaitResult(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): WalletWriteResult<ByteArray> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val deleted = sendDelete(
            walletHandle, ownerId, contractId, documentType, documentId,
            signerHandle, actionFeeAgreement, out,
        )
        walletWriteResult(out) { deleted }
    }

    private fun sendDelete(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitResultOut: Array<String?>?,
    ): ByteArray {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        return mapNativeErrors {
            native.delete(
                walletHandle, ownerId, contractId, documentType, documentId,
                actionFeeAgreement?.toJson(), signerHandle, waitResultOut,
            )
        }
    }

    /**
     * Delete + broadcast the `indexOnly` document [documentId] on [contractId]'s [documentType],
     * owned by [ownerId], by its values — signed via [signerHandle] with the owner's
     * AUTHENTICATION key that the document type's security level requires and the signer can
     * sign with, which Rust selects. Mirrors Swift
     * `ManagedPlatformWallet.deleteDocument(ownerIdentityId:contractId:documentType:documentId:propertiesJSON:signer:)`,
     * over `platform_wallet_document_delete_by_values`.
     *
     * The delete an `indexOnly` document type needs: it keeps no document row, so the
     * transition carries the values that identify its entries, and [delete] (ids only) is
     * refused for it. Any other document type is refused here before anything is signed.
     * Take [documentId] from the document as a search returns it (its `$id`), not from the
     * create's result: the create reports the id it built before the broadcast, which can
     * differ from the stored one. Platform identifies the entries by their values and does not
     * match [documentId] against them. [propertiesJson] is the document's own properties as it
     * was created with them, in the create's format. A type whose entries commit to `$createdAt`
     * also needs that timestamp as a `"$createdAt"` number of milliseconds in the same object;
     * no other `$` field and no property the type does not declare is accepted. Rust decides all
     * of it. A refusal made before anything is signed (a contract or document type it cannot
     * read, a type that is not `indexOnly`, values it does not accept) arrives as a
     * [org.dashfoundation.dashsdk.errors.DashSdkError] whose `delivery` is
     * [org.dashfoundation.dashsdk.errors.PaymentDelivery.NOT_SENT]: nothing was sent. Only a
     * failure from signing onward can be
     * [org.dashfoundation.dashsdk.errors.PaymentDelivery.MAYBE_SENT]: the delete may then have
     * reached Platform, so read the document's state before trying again. A refusal by Platform
     * carries its consensus code in `consensusError`.
     *
     * A delete whose proof came back is returned even when the caller is cancelled while the
     * native call finishes, so a caller never mistakes a completed delete for a cancelled one.
     *
     * @return the 32-byte [documentId] that was passed in, once Platform returns a proof that
     * the entry is absent at the proof's block. An index-only document keeps no row, so that
     * proof would hold even had the entry never existed: a return does not prove that this call
     * removed it (`Sdk::document_delete` in rs-sdk documents the same limit).
     */
    suspend fun deleteByValues(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        propertiesJson: String,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): ByteArray = gate.opReturningCompletedResult {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        mapNativeErrors {
            TransactionsNative.documentDeleteByValuesV2(
                walletHandle,
                ownerId,
                contractId,
                documentType,
                documentId,
                propertiesJson,
                actionFeeAgreement?.toJson(),
                signerHandle,
            )
        }
    }

    /** Rust owns eligibility, key selection, submission and lifecycle observations. */
    suspend fun eraseAndObserve(
        walletHandle: Long,
        submittingIdentityId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        signerHandle: Long,
    ): DocumentEraseOutcome = gate.opReturningCompletedResult {
        sendErase(walletHandle, submittingIdentityId, contractId, documentType, documentId, signerHandle, null)
    }

    /**
     * [eraseAndObserve] with the evidence of its waits beside the outcome, as
     * [purchaseWithWaitResult]. An erase that submitted nothing
     * ([DocumentEraseOutcome] of kind `NOT_SUBMITTED`) has evidence with no steps: this call holds
     * no result of a wait. Otherwise its one step is
     * [WriteStep.DocumentErase][org.dashfoundation.dashsdk.batch.WriteStep.DocumentErase]. Port of
     * Swift's `ManagedPlatformWallet.eraseDocumentAndObserveWithWaitResult`.
     */
    suspend fun eraseAndObserveWithWaitResult(
        walletHandle: Long,
        submittingIdentityId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        signerHandle: Long,
    ): WalletWriteResult<DocumentEraseOutcome> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val outcome = sendErase(
            walletHandle, submittingIdentityId, contractId, documentType, documentId,
            signerHandle, out,
        )
        walletWriteResult(out) { outcome }
    }

    private fun sendErase(
        walletHandle: Long,
        submittingIdentityId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): DocumentEraseOutcome {
        require(submittingIdentityId.size == 32) { "submittingIdentityId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        val json = mapNativeErrors {
            native.eraseAndObserve(
                walletHandle, submittingIdentityId, contractId, documentType, documentId, signerHandle, waitResultOut,
            )
        }
        // An outcome Kotlin cannot decode is the public
        // DocumentEraseResultUnreadableException (read history before
        // retrying), which fromJson raises itself for any Exception. A JVM
        // Error (a heap that cannot hold even that, a decoder class that
        // fails to load or initialize) takes Rust's handback class.
        return try {
            DocumentEraseOutcome.fromJson(json)
        } catch (error: Error) {
            throw handbackFailure("the erase outcome", error)
        }
    }

    /**
     * Transfer + broadcast [documentId] on [contractId]'s [documentType],
     * from [ownerId] to [recipientId] — signed via [signerHandle] with the
     * owner's AUTHENTICATION key the Rust side selects for the document type.
     * Mirrors Swift `ManagedPlatformWallet.transferDocument`.
     * Only valid for document types whose schema is `transferable`; the
     * caller's UI gates against non-transferable types and self-transfer.
     * On a document type with permissions (protocol version 16) [ownerId] may
     * be an identity of the wallet that does not own the document: the write
     * is signed as it, and Platform judges the rules.
     *
     * @return the confirmed document's canonical JSON, now reflecting the
     *   new owner (its 32-byte id is the `$id` field).
     */
    suspend fun transfer(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        recipientId: ByteArray,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): String = gate.opReturningCompletedResult {
        sendTransfer(
            walletHandle, ownerId, contractId, documentType, documentId, recipientId,
            signerHandle, actionFeeAgreement, null,
        )
    }

    /**
     * [transfer] with the evidence of its waits beside the document's JSON, as
     * [purchaseWithWaitResult]. Its one step is
     * [WriteStep.DocumentTransfer][org.dashfoundation.dashsdk.batch.WriteStep.DocumentTransfer].
     * Port of Swift's `ManagedPlatformWallet.transferDocumentWithWaitResult`.
     */
    suspend fun transferWithWaitResult(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        recipientId: ByteArray,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ): WalletWriteResult<String> = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        val document = sendTransfer(
            walletHandle, ownerId, contractId, documentType, documentId, recipientId,
            signerHandle, actionFeeAgreement, out,
        )
        walletWriteResult(out) { document }
    }

    private fun sendTransfer(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        documentId: ByteArray,
        recipientId: ByteArray,
        signerHandle: Long,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitResultOut: Array<String?>?,
    ): String {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        require(recipientId.size == 32) { "recipientId must be 32 bytes" }
        return mapNativeErrors {
            native.transfer(
                walletHandle, ownerId, contractId, documentType, documentId, recipientId,
                actionFeeAgreement?.toJson(), signerHandle, waitResultOut,
            )
        }
    }
}
