package org.dashfoundation.dashsdk.documents

import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.wallet.op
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
 */
class DocumentTransactions internal constructor(
    private val gate: org.dashfoundation.dashsdk.wallet.TeardownGate? = null,
) {

    /**
     * Purchase for-sale [documentId] on [contractId]'s [documentType] for
     * [price] credits, with [purchaserId] as the buyer (and new owner) —
     * signed via [signerHandle] with the purchaser's AUTHENTICATION key the
     * Rust side selects for the document type. Mirrors Swift
     * `ManagedPlatformWallet.purchaseDocument`'s parameter order. Consensus
     * rejects a purchase where the buyer is the current owner — the caller's
     * UI gates against that self-buy case.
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
    ): String = gate.op {
        require(purchaserId.size == 32) { "purchaserId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        require(price > 0) { "price must be positive, got $price" }
        mapNativeErrors {
            TransactionsNative.documentPurchase(
                walletHandle,
                purchaserId,
                contractId,
                documentType,
                documentId,
                price,
                signerHandle,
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
    ): String = gate.op {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        require(price >= 0) { "price must be non-negative, got $price" }
        mapNativeErrors {
            TransactionsNative.documentSetPrice(
                walletHandle,
                ownerId,
                contractId,
                documentType,
                documentId,
                price,
                signerHandle,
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
    ): String = create(
        walletHandle,
        ownerId,
        contractId,
        documentType,
        propertiesJson,
        signerHandle,
        maxContestFund,
        entropy = null,
    )

    /**
     * [create] with the [entropy] the document id is derived from supplied
     * by the caller — the Kotlin counterpart of the entropy Swift passes to
     * `dash_sdk_document_put_to_platform_and_wait`
     * (`StateTransitionExtensions.documentPut`).
     *
     * Through protocol version 13 the id is derived from the contract,
     * owner, type and entropy alone. From protocol version 14 the
     * identity-contract nonce the create is signed with is part of it too,
     * and every call signs with a new nonce, so calling again with the same
     * [entropy] creates a second document with a different id instead of
     * being refused as a duplicate. Supplied entropy does not make calling
     * again after an unknown outcome safe.
     *
     * @param entropy exactly 32 bytes, copied before the call suspends;
     *   `null` has the SDK generate them, as [create] without it does.
     */
    suspend fun create(
        walletHandle: Long,
        ownerId: ByteArray,
        contractId: ByteArray,
        documentType: String,
        propertiesJson: String,
        signerHandle: Long,
        maxContestFund: Long? = null,
        entropy: ByteArray?,
    ): String {
        val entropyCopy = entropy?.copyOf()
        return gate.op {
            require(ownerId.size == 32) { "ownerId must be 32 bytes" }
            require(contractId.size == 32) { "contractId must be 32 bytes" }
            require(maxContestFund == null || maxContestFund >= 0) {
                "maxContestFund must be non-negative, got $maxContestFund"
            }
            require(entropyCopy == null || entropyCopy.size == 32) {
                "entropy must be 32 bytes, got ${entropyCopy?.size}"
            }
            mapNativeErrors {
                TransactionsNative.documentCreate(
                    walletHandle,
                    ownerId,
                    contractId,
                    documentType,
                    propertiesJson,
                    maxContestFund ?: 0L,
                    entropyCopy,
                    signerHandle,
                )
            }
        }
    }

    /**
     * Replace + broadcast the full property set of [documentId] on
     * [contractId]'s [documentType], owned by [ownerId] — signed via
     * [signerHandle] with the owner's AUTHENTICATION key the Rust side
     * selects for the document type. Mirrors Swift
     * `ManagedPlatformWallet.replaceDocument`. The document revision is
     * bumped on the Rust side; the caller does not pass a revision.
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
    ): String = gate.op {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        mapNativeErrors {
            TransactionsNative.documentReplace(
                walletHandle,
                ownerId,
                contractId,
                documentType,
                documentId,
                propertiesJson,
                signerHandle,
            )
        }
    }

    /**
     * Delete + broadcast [documentId] on [contractId]'s [documentType],
     * owned by [ownerId] — signed via [signerHandle] with the owner's
     * AUTHENTICATION key the Rust side selects for the document type.
     * Mirrors Swift `ManagedPlatformWallet.deleteDocument`. Delete returns no
     * document body.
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
    ): ByteArray = gate.op {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        mapNativeErrors {
            TransactionsNative.documentDelete(
                walletHandle,
                ownerId,
                contractId,
                documentType,
                documentId,
                signerHandle,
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
     * of it. Its refusals arrive as a [org.dashfoundation.dashsdk.errors.DashSdkError] whose
     * delivery is "may have been sent", like a failed broadcast: platform-wallet raises both as
     * the same error, so a caller cannot yet tell a refusal before signing from a delete that
     * may have reached Platform, and should read the document's state before trying again
     * (dashpay/platform#6977).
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
    ): ByteArray = gate.opReturningCompletedResult {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        mapNativeErrors {
            TransactionsNative.documentDeleteByValues(
                walletHandle,
                ownerId,
                contractId,
                documentType,
                documentId,
                propertiesJson,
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
    ): DocumentEraseOutcome = gate.op {
        require(submittingIdentityId.size == 32) { "submittingIdentityId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        val json = mapNativeErrors {
            TransactionsNative.documentEraseAndObserve(
                walletHandle, submittingIdentityId, contractId, documentType, documentId, signerHandle,
            )
        }
        // An outcome Kotlin cannot decode is the public
        // DocumentEraseResultUnreadableException (read history before
        // retrying), which fromJson raises itself for any Exception. A JVM
        // Error (a heap that cannot hold even that, a decoder class that
        // fails to load or initialize) takes Rust's handback class.
        try {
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
    ): String = gate.op {
        require(ownerId.size == 32) { "ownerId must be 32 bytes" }
        require(contractId.size == 32) { "contractId must be 32 bytes" }
        require(documentId.size == 32) { "documentId must be 32 bytes" }
        require(recipientId.size == 32) { "recipientId must be 32 bytes" }
        mapNativeErrors {
            TransactionsNative.documentTransfer(
                walletHandle,
                ownerId,
                contractId,
                documentType,
                documentId,
                recipientId,
                signerHandle,
            )
        }
    }
}
