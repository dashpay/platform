package org.dashfoundation.dashsdk.batch

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNamingStrategy
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.documents.DocumentActionFeeAgreement
import org.dashfoundation.dashsdk.documents.DocumentActionFeeQuote
import org.dashfoundation.dashsdk.persistence.hexToByteArray

/** The SDK returns an outcome directly. The wallet pairs it with its pending record. */
internal object BatchJson {
    @OptIn(ExperimentalSerializationApi::class)
    private val json = Json {
        namingStrategy = JsonNamingStrategy.SnakeCase
        ignoreUnknownKeys = true
    }

    fun encode(items: List<BatchItem>): String = json.encodeToString(items)

    fun encode(agreement: DocumentActionFeeAgreement): String = json.encodeToString(agreement)

    /** The JSON `dash_sdk_document_action_fee_quote` returns; `null` for an action not charged. */
    fun actionFeeQuote(text: String): DocumentActionFeeQuote? {
        val quote = json.parseToJsonElement(text).takeUnless { it == JsonNull }?.jsonObject ?: return null
        val charged = quote.field<JsonObject>("charged")
        return DocumentActionFeeQuote(
            chargedOwner = charged.field("owner"),
            chargedModerators = charged.field("moderators"),
            agreement = quote.field("agreement"),
        )
    }

    private inline fun <reified T> JsonObject.field(name: String): T =
        json.decodeFromJsonElement(getValue(name))

    private inline fun <reified T> JsonObject.optional(name: String): T? =
        get(name)?.takeUnless { it == JsonNull }?.let { json.decodeFromJsonElement<T>(it) }

    // Both discriminators must be known. A future tag reusing a familiar
    // name (or the converse) still reaches the app with its full payload.
    private val JsonObject.kind get() = field<Int>("tag") to field<String>("type")

    /**
     * The receipt JSON rs-sdk-ffi writes for a refusal (`receipt_to_json`), or
     * `null` for none, or for text that does not decode as one: an unreadable
     * receipt must not replace the error it came with.
     */
    fun receiptOrNull(text: String?): VerifiedTransactionReceipt? = text?.let {
        runCatching { json.decodeFromString<VerifiedTransactionReceipt>(it) }.getOrNull()
    }

    /**
     * The JSON rs-sdk-ffi writes for the state around a refusal's block
     * (`refusal_state_around_block_to_json`): `before` and `after`, each in a
     * verified shape of [StateBeforeBlockVerification]. `null` for none, or
     * for text that does not decode as one: an unreadable pair must not
     * replace the error it came with.
     */
    fun refusalStateAroundBlockOrNull(text: String?): RefusalStateAroundBlock? = text?.let {
        runCatching { json.parseToJsonElement(it).jsonObject.refusalStateAroundBlock() }.getOrNull()
    }

    private fun JsonObject.refusalStateAroundBlock(): RefusalStateAroundBlock = RefusalStateAroundBlock(
        before = field<JsonObject>("before").stateBeforeBlock(),
        after = field<JsonObject>("after").stateBeforeBlock(),
    )

    /**
     * A refused batch's `state_around_block`, in the shape
     * [refusalStateAroundBlockOrNull] reads, or `null` for none or for one
     * that does not decode: an unreadable pair must not replace the refusal.
     */
    private fun JsonObject.batchStateAroundBlockOrNull(): RefusalStateAroundBlock? =
        runCatching { optional<JsonObject>("state_around_block")?.refusalStateAroundBlock() }.getOrNull()

    fun transition(text: String): TransitionPair = with(json.parseToJsonElement(text).jsonObject) {
        TransitionPair(
            transaction = field<String>("transaction").hexToByteArray(),
            witness = optional<String>("witness")?.hexToByteArray(),
            id = field<String>("id").hexToByteArray(),
            receipt = optional("receipt"),
        )
    }

    fun outcome(text: String): BatchResult {
        val root = json.parseToJsonElement(text).jsonObject
        val result = root["result"]?.jsonObject ?: root
        return with(result) {
            BatchResult(
                items = items(),
                batchEntries = stateEntries("batch_entries"),
                guarantee = field<JsonObject>("guarantee").guarantee(),
                ownerBalance = field("owner_balance"),
                metadata = field("metadata"),
                receipt = field("receipt"),
                intent = root.intent(),
                stateBeforeBlock = field<JsonObject>("state_before_block").stateBeforeBlock(),
            )
        }
    }

    private fun JsonObject.items() = getValue("items").jsonArray.map { element ->
        val item = element.jsonObject
        BatchItemResult(
            item.field("item_index"),
            item.field<JsonObject>("kind").itemKind(),
            item.stateEntries("entries"),
        )
    }

    private fun JsonObject.stateBeforeBlock(): StateBeforeBlockVerification = when (val id = kind) {
        0 to "not_in_response" -> StateBeforeBlockVerification.NotInResponse
        1 to "not_readable" -> StateBeforeBlockVerification.NotReadable
        2 to "verified" -> StateBeforeBlockVerification.Verified(
            BatchStateBeforeBlock(
                items = items(),
                batchEntries = stateEntries("batch_entries"),
                ownerBalance = field("owner_balance"),
                metadata = field("metadata"),
            ),
        )
        3 to "verified_balance_transfer" -> StateBeforeBlockVerification.VerifiedBalanceTransfer(
            field("sender"), field("recipient"), field("owner_balance"), field("metadata"),
        )
        4 to "verified_identity" -> StateBeforeBlockVerification.VerifiedIdentity(
            field("identity"), field("owner_balance"), field("metadata"),
        )
        5 to "verified_entries" -> StateBeforeBlockVerification.VerifiedEntries(
            stateEntries("entries"), field("owner_balance"), field("metadata"),
        )
        else -> StateBeforeBlockVerification.Other(id.first, this)
    }

    /** The evidence a `dash_sdk_*_with_wait_result` call wrote. */
    fun waitEvidence(text: String): WaitEvidence = json.parseToJsonElement(text).jsonObject.waitEvidence()

    private fun JsonObject.waitEvidence(): WaitEvidence = WaitEvidence(
        guarantee = field<JsonObject>("guarantee").guarantee(),
        executionProved = field("execution_proved"),
        ownerBalance = field("owner_balance"),
        metadata = field("metadata"),
        receipt = field("receipt"),
        stateBeforeBlock = field<JsonObject>("state_before_block").stateBeforeBlock(),
    )

    /**
     * The evidence a `platform_wallet_*_with_wait_result` call wrote: its `steps` in the order
     * they were sent. A step's `wait_result` is read by the parser of [waitEvidence], the one
     * every typed write's evidence goes through. A step name or an absent reason this version
     * does not know is kept as written. An object that breaks the contract throws: no `steps`
     * list, a step without its `step` name or without both `wait_result` and `absent`, a step
     * with both or neither set, or a wait or reason that does not read.
     */
    fun walletWriteEvidence(text: String): WalletWriteEvidence = WalletWriteEvidence(
        json.parseToJsonElement(text).jsonObject.getValue("steps").jsonArray.map { it.jsonObject.stepEvidence() },
    )

    private fun JsonObject.stepEvidence(): StepEvidence {
        val wait = getValue("wait_result")
        val absent = getValue("absent")
        val waited = wait != JsonNull
        require(waited != (absent != JsonNull)) { "a step carries exactly one of wait_result and absent" }
        return StepEvidence(
            step = WriteStep.named(field("step")),
            wait = if (waited) {
                StepWait.Waited(wait.jsonObject.waitEvidence())
            } else {
                StepWait.Absent(absent.jsonObject.absentWait())
            },
        )
    }

    private fun JsonObject.absentWait(): AbsentWait = when (val id = kind) {
        0 to "earlier_result_adopted" -> AbsentWait.EarlierResultAdopted
        1 to "proved_by_later_read" -> AbsentWait.ProvedByLaterRead
        2 to "effect_proved_by_later_read" -> AbsentWait.EffectProvedByLaterRead
        else -> AbsentWait.Other(id.first, this)
    }

    /**
     * The error of a failed call, from its envelope. A signed batch brings
     * Rust's own answers on whether it may still execute and was ever sent; an
     * envelope whose record lacks them is unreadable.
     *
     * Even with no intent, `BatchException.mayStillExecute` or any
     * non-`BatchException` failure during or after submission means the batch
     * may have been signed and sent. Do not re-sign until resolved.
     */
    fun failure(text: String?, message: String): BatchError {
        if (text == null) return BatchError.SdkError(message)
        return try {
            decodeFailure(json.parseToJsonElement(text).jsonObject, message)
        } catch (_: Exception) {
            BatchError.UnreadableOutcome(message)
        }
    }

    private fun decodeFailure(root: JsonObject, message: String): BatchError {
        require("error" in root && "intent" in root)
        val intent = root.intent()
        val error = root.optional<JsonObject>("error")
        if (error == null) {
            return if (intent == null) BatchError.SdkError(message) else BatchError.FailedAfterSigning(message, intent)
        }
        return when (val kind = error.kind) {
            0 to "insufficient_balance" -> BatchError.InsufficientBalance(
                error.field("required"), error.field("found"), intent,
            )
            1 to "refused" -> BatchError.Refused(
                BatchRefusal(
                    receipt = error.field("receipt"),
                    provedIncludedPaid = error.field("proved_included_paid"),
                    hints = json.decodeFromJsonElement(error),
                    stateAroundBlock = error.batchStateAroundBlockOrNull(),
                ),
                intent,
            )
            2 to "missing_detail" -> BatchError.MissingDetail(
                error.field("code"), error.field("message"), error.field("item_index"),
                error.field("receipt"), error.field("proved_included_paid"), intent,
                stateAroundBlock = error.batchStateAroundBlockOrNull(),
            )
            3 to "execution_not_proved" -> BatchError.ExecutionNotProved(error.field("message"), intent)
            else -> BatchError.Other(kind.first, error, intent)
        }
    }

    fun pending(text: String): List<BatchIntent> =
        json.parseToJsonElement(text).jsonArray.map { it.jsonObject.record() }

    fun resolved(text: String): BatchIntent = json.parseToJsonElement(text).jsonObject.record()

    private fun JsonObject.intent(): BatchIntent? = optional<JsonObject>("intent")?.record()

    private fun JsonObject.record(): BatchIntent {
        val state = field<JsonObject>("state")
        return BatchIntent(
            intentId = field("intent_id"),
            attempts = field("attempts"),
            state = when (state.kind) {
                0 to "unresolved" -> BatchIntent.State.Unresolved
                1 to "included" -> BatchIntent.State.Included(state.field("attempt_id"), state.field("receipt"))
                2 to "first_nonce_consumed" -> BatchIntent.State.FirstNonceConsumed
                else -> BatchIntent.State.Other(state.kind.first, state)
            },
            identityId = optional("identity_id"),
            firstContract = optional("first_contract"),
            nonces = optional("nonces"),
            heldNonces = optional("held_nonces"),
            consumedNonces = optional("consumed_nonces"),
            notesSpentElsewhere = optional("notes_spent_elsewhere"),
            mayStillExecute = field("may_still_execute"),
            neverSent = field("never_sent"),
        )
    }

    private fun JsonObject.guarantee(): ProofGuarantee = when (val id = kind) {
        0 to "execution_proved" -> ProofGuarantee.ExecutionProved
        1 to "affected_state" -> ProofGuarantee.AffectedState
        else -> ProofGuarantee.Other(id.first, this)
    }

    private fun JsonObject.itemKind(): BatchItemKind = when (val id = kind) {
        0 to "document_create" -> BatchItemKind.DocumentCreate
        1 to "document_replace" -> BatchItemKind.DocumentReplace
        2 to "document_delete" -> BatchItemKind.DocumentDelete
        3 to "document_transfer" -> BatchItemKind.DocumentTransfer
        4 to "document_update_price" -> BatchItemKind.DocumentUpdatePrice
        5 to "document_purchase" -> BatchItemKind.DocumentPurchase
        6 to "document_index_only_delete" -> BatchItemKind.DocumentIndexOnlyDelete
        7 to "document_erase" -> BatchItemKind.DocumentErase
        8 to "token_burn" -> BatchItemKind.TokenBurn
        9 to "token_mint" -> BatchItemKind.TokenMint
        10 to "token_transfer" -> BatchItemKind.TokenTransfer
        11 to "token_freeze" -> BatchItemKind.TokenFreeze
        12 to "token_unfreeze" -> BatchItemKind.TokenUnfreeze
        13 to "token_destroy_frozen_funds" -> BatchItemKind.TokenDestroyFrozenFunds
        14 to "token_claim" -> BatchItemKind.TokenClaim
        15 to "token_emergency_action" -> BatchItemKind.TokenEmergencyAction
        16 to "token_config_update" -> BatchItemKind.TokenConfigUpdate
        17 to "token_direct_purchase" -> BatchItemKind.TokenDirectPurchase
        18 to "token_set_price_for_direct_purchase" -> BatchItemKind.TokenSetPriceForDirectPurchase
        19 to "token_shield" -> BatchItemKind.TokenShield
        20 to "token_unshield" -> BatchItemKind.TokenUnshield
        21 to "token_shielded_transfer" -> BatchItemKind.TokenShieldedTransfer
        22 to "token_mint_to_pool" -> BatchItemKind.TokenMintToPool
        23 to "token_burn_from_pool" -> BatchItemKind.TokenBurnFromPool
        24 to "token_claim_to_pool" -> BatchItemKind.TokenClaimToPool
        25 to "token_direct_purchase_to_pool" -> BatchItemKind.TokenDirectPurchaseToPool
        else -> BatchItemKind.Other(id.first, this)
    }

    private fun JsonObject.stateEntries(name: String) = getValue(name).jsonArray.map { element ->
        val entry = element.jsonObject
        StateEntry(entry.field<JsonObject>("key").key(), entry.field<JsonObject>("state").state())
    }

    private fun JsonObject.groupStatus() = when (field<JsonObject>("status").kind) {
        0 to "active" -> GroupActionStatus.Active
        1 to "closed" -> GroupActionStatus.Closed
        else -> null
    }

    private fun JsonObject.key(): StateKey = when (val id = kind) {
        0 to "document" -> StateKey.Document(
            field("contract_id"), field("document_type"), field("document_id"), field("contested"),
        )
        1 to "index_only" -> StateKey.IndexOnly(
            field("contract_id"), field("document_type"), field("path"), field("key"),
        )
        2 to "token_balance" -> StateKey.TokenBalance(field("token_id"), field("identity_id"))
        3 to "token_info" -> StateKey.TokenInfo(field("token_id"), field("identity_id"))
        4 to "token_history_document" -> StateKey.TokenHistoryDocument(
            field("token_id"), field("document_type"), field("document_id"),
        )
        5 to "token_direct_purchase_price" -> StateKey.TokenDirectPurchasePrice(field("token_id"))
        6 to "token_pool_nullifier" -> StateKey.TokenPoolNullifier(field("token_id"), field("nullifier"))
        7 to "token_pool_state" -> StateKey.TokenPoolState(field("token_id"))
        8 to "group_action_signer" -> groupStatus()?.let {
            StateKey.GroupActionSigner(
                field("contract_id"), field("group_position"), field("action_id"), it, field("signer_id"),
            )
        } ?: StateKey.Other(id.first, this)
        9 to "group_action_status" -> StateKey.GroupActionStatusKey(
            field("contract_id"), field("group_position"), field("action_id"),
        )
        10 to "identity_credit_balance" -> StateKey.IdentityCreditBalance(field("identity_id"))
        11 to "identity_revision" -> StateKey.IdentityRevision(field("identity_id"))
        12 to "address_balance" -> StateKey.AddressBalance(field("address"))
        13 to "credit_pool_nullifier" -> StateKey.CreditPoolNullifier(field("nullifier"))
        else -> StateKey.Other(id.first, this)
    }

    private fun JsonObject.state(): EntryState = when (val id = kind) {
        0 to "value" -> EntryState.Value(field<JsonObject>("value").stateValue())
        1 to "absent" -> EntryState.Absent
        2 to "commitment" -> EntryState.Commitment(field("stored"), field("matches_item"))
        else -> EntryState.Other(id.first, this)
    }

    private fun JsonObject.stateValue(): StateValue = when (val id = kind) {
        0 to "document" -> StateValue.Document(field("document"))
        1 to "credits" -> StateValue.Credits(field("credits"))
        2 to "token_amount" -> StateValue.TokenAmount(field("amount"))
        3 to "token_info" -> StateValue.TokenInfo(field("frozen"))
        4 to "token_pricing_schedule" -> {
            val pricing = field<JsonObject>("pricing")
            when (pricing.kind) {
                0 to "single_price", 1 to "set_prices" -> StateValue.TokenPricingSchedule(field("pricing"))
                else -> StateValue.Other(id.first, this)
            }
        }
        5 to "group_signer_power" -> StateValue.GroupSignerPower(field("member_power"), field("total_power"))
        6 to "group_action_status" -> groupStatus()?.let { StateValue.GroupStatus(it) }
            ?: StateValue.Other(id.first, this)
        7 to "raw_bytes" -> StateValue.RawBytes(field("bytes"))
        8 to "revision" -> StateValue.Revision(field("revision"))
        9 to "address_funds" -> StateValue.AddressFunds(field("nonce"), field("balance"))
        else -> StateValue.Other(id.first, this)
    }
}
