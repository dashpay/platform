package org.dashfoundation.dashsdk.reactnative

import java.util.Base64
import org.dashfoundation.dashsdk.documents.DocumentActionFeeQuote
import org.dashfoundation.dashsdk.documents.DocumentEraseNotSubmittedReason
import org.dashfoundation.dashsdk.documents.DocumentEraseOutcome
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHoldersPage
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHolding
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHoldingState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOffer
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOfferState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOffersPage
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOpenOffer
import org.dashfoundation.dashsdk.feeshares.ContractFeeSharePurchaseState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareTransferState
import org.dashfoundation.dashsdk.identity.DataContractUpdatePreview
import org.dashfoundation.dashsdk.identity.DataContractUpdateSource
import org.dashfoundation.dashsdk.moderation.ClaimedContractFees
import org.dashfoundation.dashsdk.moderation.ContractDocumentDeletion
import org.dashfoundation.dashsdk.moderation.ContractDocumentFieldsChange
import org.dashfoundation.dashsdk.moderation.ContractDocumentRemovalEntry
import org.dashfoundation.dashsdk.moderation.ContractDocumentRestore
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimEligibility
import org.dashfoundation.dashsdk.moderation.ContractDocumentRemovalsPage
import org.dashfoundation.dashsdk.moderation.ContractFeePotState
import org.dashfoundation.dashsdk.moderation.ContractFeePots
import org.dashfoundation.dashsdk.moderation.ContractKeptFieldValue
import org.dashfoundation.dashsdk.moderation.ContractModerationActionCounts
import org.dashfoundation.dashsdk.moderation.ContractModerationEntriesPage
import org.dashfoundation.dashsdk.moderation.ContractModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModerationReason
import org.dashfoundation.dashsdk.moderation.ContractModerationStatus
import org.dashfoundation.dashsdk.moderation.ContractSharedOwnerPotClaim
import org.dashfoundation.dashsdk.moderation.ContractTeamActionEvent
import org.dashfoundation.dashsdk.moderation.ContractTeamActionSignature
import org.dashfoundation.dashsdk.moderation.ContractTeamActionsPage
import org.dashfoundation.dashsdk.moderation.ContractWarning
import org.dashfoundation.dashsdk.moderation.ModeratedContractUser
import org.dashfoundation.dashsdk.persistence.SavedDataContract
import org.dashfoundation.dashsdk.queries.ContractWithSerialization
import org.dashfoundation.dashsdk.queries.DocumentLifecycle
import org.dashfoundation.dashsdk.queries.DocumentLifecycleState
import org.dashfoundation.dashsdk.queries.DocumentPropertyConstraint
import org.dashfoundation.dashsdk.queries.PropertyConstraintViolation
import org.dashfoundation.dashsdk.wallet.PrivateDocumentAuthMode
import org.dashfoundation.dashsdk.wallet.PrivateDocumentDirection
import org.dashfoundation.dashsdk.wallet.PrivateDocumentEntriesRead
import org.dashfoundation.dashsdk.wallet.PrivateDocumentEntry
import org.dashfoundation.dashsdk.wallet.PrivateDocumentEntryCreated
import org.dashfoundation.dashsdk.wallet.PrivateDocumentPayload
import org.dashfoundation.dashsdk.wallet.PrivateDocumentRecipientKey
import org.json.JSONArray

/**
 * The Kotlin SDK's results of the contracts area as the plain shapes of
 * `src/NativeDashSdkContracts.ts`: maps, lists, strings, numbers, booleans
 * and `null`. Every field is copied; nothing is renamed but the tags, which
 * take the names of `src/contracts.ts`. 64-bit values become decimal
 * strings, bytes lowercase hex. JSON the SDK hands over stays JSON text.
 */
internal object ContractsResults {
    fun withSerialization(contract: ContractWithSerialization): Map<String, Any?> = mapOf(
        "json" to contract.json,
        "serialization" to contract.binarySerialization?.let(Marshal::hex),
    )

    /** `SavedDataContract`, read from the stored row. */
    fun saved(saved: SavedDataContract): Map<String, Any?> = mapOf(
        "contractId" to Marshal.hex(saved.contract.id),
        "name" to saved.contract.name,
        "version" to saved.contract.version,
        "change" to saved.change.wireName,
    )

    /** A JSON array of strings, as the Kotlin SDK's `pathJson` and `keysJson` take it. */
    fun jsonStrings(values: List<String>): String = JSONArray(values).toString()

    fun propertyConstraint(rule: DocumentPropertyConstraint): Map<String, Any?> = mapOf(
        "name" to rule.name,
        "ruleJson" to rule.ruleJson,
        "reads" to rule.reads.map { mapOf("path" to it.path, "kind" to it.kind.name) },
        "readsOwner" to rule.readsOwner,
        "readsActor" to rule.readsActor,
        "readsSystem" to rule.readsSystem,
        "readsStored" to rule.readsStored,
        "readsTotals" to rule.readsTotals.map {
            mapOf(
                "kind" to it.kind.name,
                "documentType" to it.documentType,
                "property" to it.property,
                "filter" to it.filter,
            )
        },
        "readsReferenced" to rule.readsReferenced.map {
            mapOf("reference" to it.reference, "path" to it.path, "kind" to it.kind.name)
        },
    )

    /** `DocumentActionFeeQuote`, or `null` for an action that is not charged. */
    fun actionFeeQuote(quote: DocumentActionFeeQuote?): Map<String, Any?>? = quote?.let {
        mapOf(
            "chargedOwner" to it.chargedOwner.toString(),
            "chargedModerators" to it.chargedModerators.toString(),
            "agreement" to mapOf(
                "owner" to it.agreement.owner.toString(),
                "moderators" to it.agreement.moderators.toString(),
                "feeMultiplier" to it.agreement.feeMultiplier?.let { multiplier ->
                    mapOf(
                        "knownPermille" to multiplier.knownPermille.toString(),
                        "increaseTolerancePercent" to multiplier.increaseTolerancePercent.toInt(),
                    )
                },
            ),
        )
    }

    fun violation(violation: PropertyConstraintViolation?): Map<String, Any?>? = violation?.let {
        mapOf("rule" to it.rule, "violation" to it.violation.name, "message" to it.message)
    }

    fun updateSource(source: DataContractUpdateSource): Map<String, Any?> = mapOf(
        "documents" to source.documents,
        "tokens" to source.tokens,
        "groups" to source.groups,
        "keywords" to source.keywords,
        "description" to source.description,
        "config" to source.config,
        "carriesSharedDefinitions" to source.carriesSharedDefinitions,
    )

    fun updatePreview(preview: DataContractUpdatePreview): Map<String, Any?> {
        fun section(changes: DataContractUpdatePreview.SectionChanges) =
            mapOf("added" to changes.added, "changed" to changes.changed)
        return mapOf(
            "currentVersion" to preview.currentVersion.toDouble(),
            "newVersion" to preview.newVersion.toDouble(),
            "hasChanges" to preview.hasChanges,
            "documentTypes" to section(preview.documentTypes),
            "tokens" to section(preview.tokens),
            "groups" to section(preview.groups),
            "keywordsChanged" to preview.keywordsChanged,
            "descriptionChanged" to preview.descriptionChanged,
            "configChanged" to preview.configChanged,
            "configChangedFields" to preview.configChangedFields,
            "moderatorsAdded" to preview.moderatorsAdded,
            "moderatorsRemoved" to preview.moderatorsRemoved,
        )
    }

    /** The state names of `DocumentLifecycleState` in `src/contracts.ts`. */
    fun lifecycleState(state: DocumentLifecycleState): String = when (state) {
        DocumentLifecycleState.ACTIVE -> "active"
        DocumentLifecycleState.DELETED -> "deleted"
        DocumentLifecycleState.ERASING -> "erasing"
        DocumentLifecycleState.ABSENT -> "absent"
    }

    fun lifecycle(lifecycle: DocumentLifecycle?): Map<String, Any?>? = lifecycle?.let {
        mapOf(
            "state" to lifecycleState(it.state),
            "remainingRevisions" to it.remainingRevisions.toString(),
            "deletedAtMs" to it.deletedAtMs.toString(),
            "erasingStartedAtMs" to it.erasingStartedAtMs.toString(),
            "erasingFromTimeMs" to it.erasingFromTimeMs.toString(),
            "erasingFromRevision" to it.erasingFromRevision.toString(),
        )
    }

    fun eraseOutcome(outcome: DocumentEraseOutcome): Map<String, Any?> = when (outcome) {
        is DocumentEraseOutcome.NotSubmitted -> mapOf(
            "kind" to "notSubmitted",
            "reason" to when (outcome.reason) {
                DocumentEraseNotSubmittedReason.ACTIVE -> "active"
                DocumentEraseNotSubmittedReason.ABSENT -> "absent"
                DocumentEraseNotSubmittedReason.NOT_NEWEST_OWNER -> "notNewestOwner"
                DocumentEraseNotSubmittedReason.PREFLIGHT_UNAVAILABLE -> "preflightUnavailable"
            },
            "owner" to outcome.owner,
            "before" to lifecycle(outcome.before),
        )
        is DocumentEraseOutcome.Submitted -> mapOf(
            "kind" to "submitted",
            "before" to lifecycle(outcome.before),
            "after" to lifecycle(outcome.after),
        )
    }

    // ── Moderation ─────────────────────────────────────────────────────

    fun reason(reason: ContractModerationReason): Map<String, Any?> = mapOf(
        "code" to reason.code,
        "text" to reason.text,
        "documents" to reason.documents?.map {
            mapOf("documentTypeName" to it.documentTypeName, "documentId" to it.documentId)
        },
        "reasonDocumentId" to reason.reasonDocumentId,
    )

    private fun warnings(warnings: List<ContractWarning>?): List<Map<String, Any?>>? = warnings?.map {
        mapOf("warnedAtMs" to Marshal.decimal(it.warnedAtMs), "reason" to reason(it.reason))
    }

    fun status(status: ContractModerationStatus): Map<String, Any?> = mapOf(
        "lists" to status.lists.map { it.jsonName },
        "banned" to status.banned,
        "banReason" to status.banReason?.let(::reason),
        "suspendedUntilMs" to status.suspendedUntilMs?.let(Marshal::decimal),
        "suspensionReason" to status.suspensionReason?.let(::reason),
        "warnings" to warnings(status.warnings),
    )

    fun entriesPage(page: ContractModerationEntriesPage): Map<String, Any?> = mapOf(
        "entries" to page.entries.map { entry ->
            mapOf(
                "identityId" to entry.identityId,
                "untilMs" to entry.untilMs?.let(Marshal::decimal),
                "reason" to reason(entry.reason),
                "warnings" to warnings(entry.warnings),
            )
        },
        "nextStartAfter" to page.nextStartAfter,
    )

    fun keptValue(value: ContractKeptFieldValue): Map<String, Any?> = when (value) {
        ContractKeptFieldValue.Null -> mapOf("type" to "null")
        is ContractKeptFieldValue.Bool -> mapOf("type" to "bool", "value" to value.value)
        is ContractKeptFieldValue.Int -> mapOf("type" to "int", "value" to value.value.toString())
        is ContractKeptFieldValue.UInt -> mapOf("type" to "uint", "value" to value.value.toString())
        is ContractKeptFieldValue.Int128 -> mapOf("type" to "int128", "value" to value.value)
        is ContractKeptFieldValue.UInt128 -> mapOf("type" to "uint128", "value" to value.value)
        is ContractKeptFieldValue.Double -> mapOf("type" to "double", "value" to value.value)
        is ContractKeptFieldValue.Text -> mapOf("type" to "string", "value" to value.value)
        is ContractKeptFieldValue.Identifier -> mapOf("type" to "identifier", "value" to value.value)
        // The SDK keeps the bytes as base64; they cross as hex.
        is ContractKeptFieldValue.Bytes -> mapOf("type" to "bytes", "value" to base64ToHex(value.value))
        is ContractKeptFieldValue.Array -> mapOf("type" to "array", "value" to value.values.map(::keptValue))
        is ContractKeptFieldValue.Object -> mapOf(
            "type" to "object",
            "value" to value.members.mapValues { (_, member) -> keptValue(member) },
        )
    }

    /** Base64 bytes as hex; text that is not base64 is passed on as it came. */
    private fun base64ToHex(text: String): String =
        runCatching { Marshal.hex(Base64.getDecoder().decode(text)) }.getOrDefault(text)

    fun removal(entry: ContractDocumentRemovalEntry): Map<String, Any?> = mapOf(
        "documentId" to entry.documentId,
        "documentOwnerId" to entry.documentOwnerId,
        "moderatorId" to entry.moderatorId,
        "reason" to reason(entry.reason),
        "removedAtMs" to Marshal.decimal(entry.removedAtMs),
        "documentHash" to entry.documentHash,
        "restoredBy" to entry.restoredBy,
        "restoredAtMs" to entry.restoredAtMs?.let(Marshal::decimal),
        "keptFields" to entry.keptFields.mapValues { (_, value) -> keptValue(value) },
    )

    fun removalsPage(page: ContractDocumentRemovalsPage): Map<String, Any?> = mapOf(
        "removals" to page.removals.map(::removal),
        "nextStartAfter" to page.nextStartAfter,
    )

    private fun teamActionEvent(event: ContractTeamActionEvent): Map<String, Any?> = when (event) {
        is ContractTeamActionEvent.DeleteSettledDocument -> mapOf(
            "type" to "deleteSettledDocument",
            "documentTypeName" to event.documentTypeName,
            "documentId" to event.documentId,
            "documentLastModifiedAtMs" to Marshal.decimal(event.documentLastModifiedAtMs),
            "documentRevision" to event.documentRevision?.let(Marshal::decimal),
            "reason" to reason(event.reason),
        )
    }

    fun teamActionsPage(page: ContractTeamActionsPage): Map<String, Any?> = mapOf(
        "actions" to page.actions.map { action ->
            mapOf(
                "actionId" to action.actionId,
                "proposerId" to action.proposerId,
                "proposedAtMs" to Marshal.decimal(action.proposedAtMs),
                "event" to teamActionEvent(action.event),
                "approvalCount" to action.approvalCount.toDouble(),
            )
        },
        "nextStartAtActionId" to page.nextStartAtActionId,
        "nextStartAtActionIdIncluded" to page.nextStartAtActionIdIncluded,
    )

    fun actionCounts(counts: ContractModerationActionCounts): Map<String, Any?> = mapOf(
        "counts" to counts.counts.map { mapOf("identityId" to it.identityId, "count" to Marshal.decimal(it.count)) },
    )

    private fun potState(pot: ContractFeePotState): Map<String, Any?> = mapOf(
        "credits" to pot.credits.toString(),
        "lastClaimEpoch" to pot.lastClaimEpoch,
        "lastClaimTimeMs" to pot.lastClaimTimeMs?.let(Marshal::decimal),
        "lastClaimantId" to pot.lastClaimantId,
    )

    fun feePots(pots: ContractFeePots): Map<String, Any?> = mapOf(
        "owner" to potState(pots.owner),
        "moderators" to potState(pots.moderators),
    )

    // ── Moderation: the wallet's claims and writes ─────────────────────

    fun eligibility(eligibility: ContractFeeClaimEligibility): Map<String, Any?> = mapOf(
        "contractId" to eligibility.contractId,
        "ownerPotClaimants" to eligibility.ownerPotClaimants,
        "feeShareOwed" to eligibility.feeShareOwed.map {
            mapOf("identityId" to it.identityId, "owed" to it.owed.toString())
        },
        "moderatorsPotClaimants" to eligibility.moderatorsPotClaimants,
        "moderatorsPotTeam" to eligibility.moderatorsPotTeam.jsonName,
    )

    fun claimedFees(claimed: ClaimedContractFees): Map<String, Any?> = mapOf(
        "contractId" to claimed.contractId,
        "pot" to claimed.pot.jsonName,
        "potAfterClaim" to potState(claimed.potAfterClaim),
        "balances" to claimed.balances.map {
            mapOf("identityId" to it.identityId, "balance" to it.balance.toString())
        },
        "sharedOwnerPot" to claimed.sharedOwnerPot?.let(::sharedOwnerPot),
    )

    // ── Contract fee shares (protocol version 16) ──────────────────────
    //
    // Credits cross as decimal strings, as every 64-bit quantity of this package does, and
    // so do the two values 128 bits wide. A number of shares fits a JavaScript number.

    private fun sharedOwnerPot(shared: ContractSharedOwnerPotClaim): Map<String, Any?> = mapOf(
        "claimantId" to shared.claimantId,
        "payout" to shared.payout.jsonName,
        "holding" to shared.holding?.let(::feeShareHolding),
        "owed" to shared.owed.toString(),
        "paidOut" to shared.paidOut.toString(),
    )

    private fun feeShareHolding(holding: ContractFeeShareHolding): Map<String, Any?> = mapOf(
        "shares" to holding.shares.toDouble(),
        "settledIndex" to holding.settledIndex.toString(),
        "unclaimed" to holding.unclaimed.toString(),
    )

    private fun feeShareOffer(offer: ContractFeeShareOffer): Map<String, Any?> = mapOf(
        "shares" to offer.shares.toDouble(),
        "pricePerShare" to offer.pricePerShare.toString(),
    )

    fun feeShareHoldingState(state: ContractFeeShareHoldingState): Map<String, Any?> = mapOf(
        "contractId" to state.contractId,
        "holding" to state.holding?.let(::feeShareHolding),
        "potCredits" to state.potCredits.toString(),
        "paidOut" to state.paidOut?.toString(),
    )

    fun feeShareHoldersPage(page: ContractFeeShareHoldersPage): Map<String, Any?> = mapOf(
        "holders" to page.holders.map { feeShareHolding(it.holding) + ("identityId" to it.identityId) },
        "nextStartAfter" to page.nextStartAfter,
    )

    fun feeShareOpenOffer(offer: ContractFeeShareOpenOffer): Map<String, Any?> = mapOf(
        "sellerId" to offer.sellerId,
        "shares" to offer.shares.toDouble(),
        "pricePerShare" to offer.pricePerShare.toString(),
    )

    fun feeShareOffersPage(page: ContractFeeShareOffersPage): Map<String, Any?> = mapOf(
        "offers" to page.offers.map(::feeShareOpenOffer),
        "nextStartAfter" to page.nextStartAfter,
    )

    fun feeShareTransferState(state: ContractFeeShareTransferState): Map<String, Any?> = mapOf(
        "contractId" to state.contractId,
        "senderId" to state.senderId,
        "senderHolding" to state.senderHolding?.let(::feeShareHolding),
        "senderOffer" to state.senderOffer?.let(::feeShareOffer),
        "recipientId" to state.recipientId,
        "recipientHolding" to state.recipientHolding?.let(::feeShareHolding),
    )

    fun feeShareOfferState(state: ContractFeeShareOfferState): Map<String, Any?> = mapOf(
        "contractId" to state.contractId,
        "sellerId" to state.sellerId,
        "offer" to state.offer?.let(::feeShareOffer),
    )

    fun feeSharePurchaseState(state: ContractFeeSharePurchaseState): Map<String, Any?> = mapOf(
        "contractId" to state.contractId,
        "buyerId" to state.buyerId,
        "buyerHolding" to state.buyerHolding?.let(::feeShareHolding),
        "buyerBalance" to state.buyerBalance.toString(),
        "sellerId" to state.sellerId,
        "sellerHolding" to state.sellerHolding?.let(::feeShareHolding),
        "sellerOffer" to state.sellerOffer?.let(::feeShareOffer),
        "sellerBalance" to state.sellerBalance?.toString(),
    )

    fun moderationOffer(offer: ContractModerationOffer): Map<String, Any?> = mapOf(
        "contractId" to offer.contractId,
        "moderatorsTeam" to offer.moderatorsTeam.jsonName,
        "identities" to offer.identities.map { identity ->
            mapOf(
                "identityId" to identity.identityId,
                "role" to identity.role.jsonName,
                "userActions" to identity.userActions.map { it.jsonName },
                "documentTypes" to identity.documentTypes.map { type ->
                    mapOf(
                        "documentTypeName" to type.documentTypeName,
                        "delete" to type.delete,
                        "deleteWithinSeconds" to type.deleteWithinSeconds?.toDouble(),
                        "restore" to type.restore,
                        "changeableFields" to type.changeableFields,
                        "settledDeletion" to type.settledDeletion?.let { rule ->
                            mapOf(
                                "approvals" to rule.approvals.toDouble(),
                                "leader" to rule.leader,
                                "approversPredateDocument" to rule.approversPredateDocument,
                            )
                        },
                    )
                },
                "approveTeamActions" to identity.approveTeamActions,
            )
        },
    )

    fun moderatedUser(user: ModeratedContractUser): Map<String, Any?> = mapOf(
        "contractId" to user.contractId,
        "identityId" to user.identityId,
        "status" to status(user.status),
    )

    /** The SDK carries the document bytes as base64; they cross as hex. */
    fun documentDeletion(deletion: ContractDocumentDeletion): Map<String, Any?> = mapOf(
        "contractId" to deletion.contractId,
        "documentTypeName" to deletion.documentTypeName,
        "documentId" to deletion.documentId,
        "removal" to deletion.removal?.let(::removal),
        "documentBytes" to deletion.documentData?.let(Marshal::hex),
    )

    fun documentRestore(restore: ContractDocumentRestore): Map<String, Any?> = mapOf(
        "contractId" to restore.contractId,
        "documentTypeName" to restore.documentTypeName,
        "documentId" to restore.documentId,
        "removal" to removal(restore.removal),
    )

    fun fieldsChange(change: ContractDocumentFieldsChange): Map<String, Any?> = mapOf(
        "contractId" to change.contractId,
        "documentTypeName" to change.documentTypeName,
        "documentId" to change.documentId,
        "revision" to change.revision?.toString(),
        "documentJson" to change.documentJson,
    )

    fun teamActionSignature(signature: ContractTeamActionSignature): Map<String, Any?> = mapOf(
        "contractId" to signature.contractId,
        "actionId" to signature.actionId,
        "status" to signature.status.jsonName,
    )

    /**
     * `Sdk.contracts.fetchMany`'s contracts as the JSON text of an array, in the order of
     * [ids]; an id the answer maps to no contract is left out, as the Swift SDK leaves out a
     * contract Platform proves absent. Each contract crosses as the JSON text the SDK handed over.
     */
    fun contractsArray(ids: List<String>, contracts: Map<String, String?>): String =
        ids.mapNotNull { contracts[it] }.joinToString(separator = ",", prefix = "[", postfix = "]")

    // ── Private documents ─────────────────────────────────────────────

    fun privateEntry(entry: PrivateDocumentEntry): Map<String, Any?> {
        val row = mutableMapOf<String, Any?>(
            "position" to Marshal.decimal(entry.position),
            "blockHeight" to Marshal.decimal(entry.blockHeight),
            "blockTimeMs" to Marshal.decimal(entry.blockTimeMs),
            "direction" to when (entry.direction) {
                PrivateDocumentDirection.RECEIVED -> "received"
                PrivateDocumentDirection.SENT -> "sent"
            },
            "walletIdentityId" to Marshal.hex(entry.walletIdentityId),
            "walletKeyId" to entry.walletKeyId.toDouble(),
            "recipientIdentityId" to Marshal.hex(entry.recipientIdentityId),
            "authMode" to when (entry.authMode) {
                PrivateDocumentAuthMode.ANONYMOUS -> "anonymous"
                PrivateDocumentAuthMode.DENIABLE_MAC -> "deniableMac"
                PrivateDocumentAuthMode.SIGNATURE -> "signature"
            },
            "claimedSenderIdentityId" to entry.claimedSenderIdentityId?.let(Marshal::hex),
            "claimedSenderKeyId" to entry.claimedSenderKeyId?.toDouble(),
            "commitment" to Marshal.hex(entry.commitment),
        )
        when (val payload = entry.payload) {
            is PrivateDocumentPayload.Properties -> {
                row["payload"] = "properties"
                row["propertiesJson"] = payload.json
            }
            is PrivateDocumentPayload.Refused -> {
                row["payload"] = "refused"
                row["refusedReason"] = payload.reason
            }
        }
        return row
    }

    fun privateRead(read: PrivateDocumentEntriesRead): Map<String, Any?> = mapOf(
        "entries" to read.entries.map(::privateEntry),
        "cursorPosition" to Marshal.decimal(read.cursor.position),
        "provedTotalCount" to read.cursor.provedTotalCount?.let(Marshal::decimal),
        "restarted" to read.restarted,
        "pagesRead" to read.pagesRead.toDouble(),
        "rejectedCount" to read.rejectedCount.toDouble(),
        "identityCount" to read.identityCount.toDouble(),
        "unscannedKeyCount" to read.unscannedKeyCount.toDouble(),
        "complete" to read.complete,
    )

    fun recipientKey(key: PrivateDocumentRecipientKey): Map<String, Any?> =
        mapOf("keyId" to key.keyId.toDouble(), "purpose" to key.purpose)

    fun entryCreated(created: PrivateDocumentEntryCreated): Map<String, Any?> =
        mapOf("commitment" to Marshal.hex(created.commitment), "senderKeyId" to created.senderKeyId.toDouble())
}
