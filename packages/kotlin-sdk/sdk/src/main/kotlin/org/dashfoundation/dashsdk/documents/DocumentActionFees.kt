package org.dashfoundation.dashsdk.documents

import kotlinx.serialization.Serializable
import org.dashfoundation.dashsdk.batch.BatchJson

/**
 * What the signer of a document write agrees to pay in action fees (a document type's
 * `actionFees`, protocol version 14). Port of Swift's `DocumentActionFeeAgreement`
 * (`Core/Utils/DocumentActionFees.swift`, as the other types of this file).
 *
 * Platform reads the contract when the write executes, not when it was signed, so a write its
 * document type charges for names the fee its signer saw. Without an agreement Platform refuses
 * it (40132), with one that is not what the type declares too (40133), and when the executing
 * epoch's fee multiplier is above what the agreement tolerates (40134). An agreement on a write
 * that is not charged is ignored.
 *
 * Take it from
 * [documentActionFeeQuote][org.dashfoundation.dashsdk.queries.Contracts.documentActionFeeQuote]
 * over the contract the user was shown. The writes never build one from the contract they fetch,
 * so a fee changed since is refused instead of paid. Rust and Platform judge it; nothing here
 * checks one.
 *
 * @property owner the owner part the document type declares, in credits, before any multiplier.
 * @property moderators the moderators part the document type declares, in credits, before any
 *   multiplier.
 * @property feeMultiplier the terms of a fee priced by the fee multiplier; `null` agrees to a
 *   fixed fee.
 */
@Serializable
data class DocumentActionFeeAgreement(
    val owner: ULong,
    val moderators: ULong,
    val feeMultiplier: AgreedFeeMultiplier?,
) {
    /** The JSON the native document writes read. */
    internal fun toJson(): String = BatchJson.encode(this)
}

/**
 * The fee multiplier a signer knew, and how far above it they accept to pay. Port of Swift's
 * `AgreedFeeMultiplier`.
 *
 * @property knownPermille the multiplier the fee shown was priced with, in permille (1000 is 1x).
 *   The current epoch's is the `fee_multiplier_permille` of the current epoch query.
 * @property increaseTolerancePercent how far above it the multiplier of the epoch the write
 *   executes in may be, in percent of it: 20 accepts up to 1.2 times. A lower one is always
 *   accepted.
 */
@Serializable
data class AgreedFeeMultiplier(val knownPermille: ULong, val increaseTolerancePercent: UShort)

/** A document action a type may charge a fee for, under its name in the `actionFees` keyword. */
enum class DocumentFeeAction(internal val wireName: String) {
    Create("create"),
    Replace("replace"),
    Delete("delete"),
    Transfer("transfer"),
    UpdatePrice("update_price"),
    Purchase("purchase"),
}

/**
 * The action fee a document type charges for an action, to show before the user agrees to it.
 * Port of Swift's `DocumentActionFeeQuote`.
 *
 * @property chargedOwner what goes to the contract's owner pot at the known multiplier, in
 *   credits. The contract owner does not pay this part of its own contract unless the contract
 *   declares fee shares.
 * @property chargedModerators what goes to the contract's moderators pot at the known multiplier,
 *   in credits.
 * @property agreement what to pass to the write once the user agrees.
 */
data class DocumentActionFeeQuote(
    val chargedOwner: ULong,
    val chargedModerators: ULong,
    val agreement: DocumentActionFeeAgreement,
)
