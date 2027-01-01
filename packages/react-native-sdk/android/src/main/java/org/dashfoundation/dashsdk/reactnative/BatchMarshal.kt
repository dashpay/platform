package org.dashfoundation.dashsdk.reactnative

import kotlin.coroutines.cancellation.CancellationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BatchIntent
import org.dashfoundation.dashsdk.batch.BatchItem
import org.dashfoundation.dashsdk.batch.BatchItemKind
import org.dashfoundation.dashsdk.batch.BatchItemResult
import org.dashfoundation.dashsdk.batch.BatchOutcome
import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.BatchResult
import org.dashfoundation.dashsdk.batch.EmergencyAction
import org.dashfoundation.dashsdk.batch.EntryState
import org.dashfoundation.dashsdk.batch.GasFeesPaidBy
import org.dashfoundation.dashsdk.batch.GroupActionInfo
import org.dashfoundation.dashsdk.batch.GroupActionStatus
import org.dashfoundation.dashsdk.batch.IdentityStateBeforeBlock
import org.dashfoundation.dashsdk.batch.ProofGuarantee
import org.dashfoundation.dashsdk.batch.RefusalStateAroundBlock
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.StateEntry
import org.dashfoundation.dashsdk.batch.StateKey
import org.dashfoundation.dashsdk.batch.StateValue
import org.dashfoundation.dashsdk.batch.StepEvidence
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.TokenDistribution
import org.dashfoundation.dashsdk.batch.TokenPaymentInfo
import org.dashfoundation.dashsdk.batch.TokenPriceTier
import org.dashfoundation.dashsdk.batch.TokenPricing
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.batch.WaitEvidence
import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.documents.AgreedFeeMultiplier
import org.dashfoundation.dashsdk.documents.DocumentActionFeeAgreement

/**
 * Conversions of the batch calls of the tokens module (`executeBatch`,
 * `listPendingBatches`, `resolvePendingBatch` in `src/tokens.ts`) between
 * the plain shapes of `src/tokens.ts` and `src/types.ts` and the Kotlin
 * SDK's `org.dashfoundation.dashsdk.batch` types.
 *
 * Ids are hex in the plain shapes; the Kotlin SDK holds them as base58 text
 * ([TokensBase58]) and the batch's own byte strings (intent and attempt ids,
 * index paths, nullifiers) as hex, passed as they are. 64-bit quantities are
 * decimal strings, and a document's properties are JSON object text, parsed
 * into the SDK's [JsonObject]. Each tagged value crosses as an object with a
 * `type`; a value the SDK does not model crosses as `{type: "other", tag,
 * json}`, `json` being the whole value as it came. Nothing is checked beyond
 * what converting needs: Rust and Platform judge every item.
 *
 * It also converts the evidence of a wait for every module that hands one
 * out: a typed write's [WaitEvidence] (the votes) and a wallet write's
 * [WalletWriteEvidenceResult] with its value (the identity credit writes), in
 * the shapes of `src/tokens.ts`, the same as `DashSdkBatchMarshal.swift` gives
 * them on iOS.
 */
internal object BatchMarshal {

    // ── Input ──────────────────────────────────────────────────────────

    /** The `items` of `ExecuteBatchArgs`, in the order given. */
    fun items(args: TokensArgs): List<BatchItem> = args.objList("items").map(::item)

    /** One [BatchItem], by its `kind`. */
    fun item(a: TokensArgs): BatchItem = when (a.string("kind")) {
        "documentCreate" -> BatchItem.DocumentCreate(
            contractId = id(a, "contractId"),
            documentType = a.string("documentType"),
            properties = properties(a),
            entropy = a.optString("entropy")?.let { Marshal.hex(Marshal.bytes(it, "${a.path}.entropy")) },
            contestFund = a.optULong("contestFund"),
            payment = payment(a),
            actionFeeAgreement = actionFeeAgreement(a),
        )
        "documentReplace" -> BatchItem.DocumentReplace(
            id(a, "contractId"), a.string("documentType"), id(a, "documentId"), properties(a), payment(a),
            actionFeeAgreement(a),
        )
        "documentDelete" -> BatchItem.DocumentDelete(
            id(a, "contractId"), a.string("documentType"), id(a, "documentId"), payment(a),
            actionFeeAgreement(a),
        )
        "documentTransfer" -> BatchItem.DocumentTransfer(
            id(a, "contractId"), a.string("documentType"), id(a, "documentId"), id(a, "recipientId"), payment(a),
            actionFeeAgreement(a),
        )
        "documentUpdatePrice" -> BatchItem.DocumentUpdatePrice(
            id(a, "contractId"), a.string("documentType"), id(a, "documentId"), a.ulong("price"), payment(a),
            actionFeeAgreement(a),
        )
        "documentPurchase" -> BatchItem.DocumentPurchase(
            id(a, "contractId"), a.string("documentType"), id(a, "documentId"), a.ulong("price"), payment(a),
            actionFeeAgreement(a),
        )
        "tokenMint" -> BatchItem.TokenMint(
            contractId = id(a, "contractId"),
            tokenPosition = position(a),
            amount = a.ulong("amount"),
            recipientId = a.optId("recipientId")?.let(TokensMarshal::base58),
            publicNote = a.optString("publicNote"),
            group = group(a),
        )
        "tokenBurn" -> BatchItem.TokenBurn(
            id(a, "contractId"), position(a), a.ulong("amount"), a.optString("publicNote"), group(a),
        )
        "tokenTransfer" -> BatchItem.TokenTransfer(
            id(a, "contractId"), position(a), a.ulong("amount"), id(a, "recipientId"), a.optString("publicNote"),
        )
        "tokenFreeze" -> BatchItem.TokenFreeze(
            id(a, "contractId"), position(a), id(a, "frozenIdentityId"), a.optString("publicNote"), group(a),
        )
        "tokenUnfreeze" -> BatchItem.TokenUnfreeze(
            id(a, "contractId"), position(a), id(a, "frozenIdentityId"), a.optString("publicNote"), group(a),
        )
        "tokenDestroyFrozenFunds" -> BatchItem.TokenDestroyFrozenFunds(
            id(a, "contractId"), position(a), id(a, "frozenIdentityId"), a.optString("publicNote"), group(a),
        )
        "tokenClaim" -> BatchItem.TokenClaim(
            id(a, "contractId"), position(a), distribution(a.string("distribution"), "${a.path}.distribution"),
            a.optString("publicNote"),
        )
        "tokenEmergencyAction" -> BatchItem.TokenEmergencyAction(
            id(a, "contractId"), position(a), emergencyAction(a.string("action"), "${a.path}.action"),
            a.optString("publicNote"), group(a),
        )
        "tokenSetPrice" -> BatchItem.TokenSetPrice(
            id(a, "contractId"), position(a), a.nullableObj("pricing")?.let(::pricing), a.optString("publicNote"),
            group(a),
        )
        "tokenDirectPurchase" -> BatchItem.TokenDirectPurchase(
            id(a, "contractId"), position(a), a.ulong("amount"), a.ulong("totalAgreedPrice"),
        )
        else -> throw BridgeException("${a.path}.kind must be one of ${ITEM_KINDS.joinToString(", ") { "\"$it\"" }}")
    }

    /** The `kind`s an item can have, in the order of [BatchItem]. */
    val ITEM_KINDS = listOf(
        "documentCreate", "documentReplace", "documentDelete", "documentTransfer", "documentUpdatePrice",
        "documentPurchase", "tokenMint", "tokenBurn", "tokenTransfer", "tokenFreeze", "tokenUnfreeze",
        "tokenDestroyFrozenFunds", "tokenClaim", "tokenEmergencyAction", "tokenSetPrice", "tokenDirectPurchase",
    )

    /** A 32-byte id, as hex, in the base58 text the Kotlin SDK's batch items take. */
    private fun id(a: TokensArgs, key: String): String = TokensMarshal.base58(a.id(key))

    private fun position(a: TokensArgs): UShort = a.uint16("tokenPosition").toUShort()

    /** `properties`: JSON object text, parsed into the SDK's [JsonObject]. */
    private fun properties(a: TokensArgs): JsonObject {
        val text = a.string("properties")
        val parsed = try {
            Json.parseToJsonElement(text)
        } catch (_: IllegalArgumentException) {
            null
        }
        return parsed as? JsonObject
            ?: throw BridgeException("${a.path}.properties must be the text of one JSON object")
    }

    /** `BatchTokenPayment`, or `null`. An omitted `gasFeesPaidBy` leaves the SDK's own default. */
    private fun payment(a: TokensArgs): TokenPaymentInfo? {
        val p = a.optObj("payment") ?: return null
        val position = p.uint16("tokenContractPosition").toUShort()
        val contract = p.optId("paymentTokenContractId")?.let(TokensMarshal::base58)
        val minimum = p.optULong("minimumTokenCost")
        val maximum = p.optULong("maximumTokenCost")
        val payer = p.optString("gasFeesPaidBy")
            ?: return TokenPaymentInfo(position, contract, minimum, maximum)
        return TokenPaymentInfo(position, contract, minimum, maximum, gasFeesPaidBy(payer, "${p.path}.gasFeesPaidBy"))
    }

    /**
     * The `actionFeeAgreement` of a document item or of a single document write, or `null` when
     * omitted or `null`. An omitted `feeMultiplier` is `null`, a fixed fee, as on iOS.
     */
    fun actionFeeAgreement(a: TokensArgs): DocumentActionFeeAgreement? {
        val fee = a.optObj("actionFeeAgreement") ?: return null
        return DocumentActionFeeAgreement(
            fee.ulong("owner"), fee.ulong("moderators"), fee.optObj("feeMultiplier")?.let(::feeMultiplier),
        )
    }

    /** An `AgreedFeeMultiplier`. */
    fun feeMultiplier(a: TokensArgs): AgreedFeeMultiplier =
        AgreedFeeMultiplier(a.ulong("knownPermille"), a.uint16("increaseTolerancePercent").toUShort())

    private fun gasFeesPaidBy(text: String, field: String): GasFeesPaidBy = when (text) {
        "documentOwner" -> GasFeesPaidBy.DocumentOwner
        "contractOwner" -> GasFeesPaidBy.ContractOwner
        "preferContractOwner" -> GasFeesPaidBy.PreferContractOwner
        else -> throw BridgeException("$field must be \"documentOwner\", \"contractOwner\" or \"preferContractOwner\"")
    }

    /** `BatchGroupAction` as the SDK's [GroupActionInfo], or `null`. */
    private fun group(a: TokensArgs): GroupActionInfo? {
        val g = a.optObj("group") ?: return null
        return when (g.string("kind")) {
            "propose" -> GroupActionInfo(g.uint16("position").toUShort(), proposer = true)
            "confirm" -> GroupActionInfo(
                g.uint16("position").toUShort(),
                proposer = false,
                actionId = TokensMarshal.base58(g.id("actionId")),
            )
            else -> throw BridgeException("${g.path}.kind must be \"propose\" or \"confirm\"")
        }
    }

    private fun distribution(text: String, field: String): TokenDistribution = when (text) {
        "preProgrammed" -> TokenDistribution.PreProgrammed
        "perpetual" -> TokenDistribution.Perpetual
        "oncePerIdentity" -> TokenDistribution.OncePerIdentity
        else -> throw BridgeException("$field must be \"preProgrammed\", \"perpetual\" or \"oncePerIdentity\"")
    }

    private fun emergencyAction(text: String, field: String): EmergencyAction = when (text) {
        "pause" -> EmergencyAction.Pause
        "resume" -> EmergencyAction.Resume
        else -> throw BridgeException("$field must be \"pause\" or \"resume\"")
    }

    /** `BatchTokenPricing`. */
    private fun pricing(p: TokensArgs): TokenPricing = when (p.string("kind")) {
        "singlePrice" -> TokenPricing.SinglePrice(p.ulong("price"))
        "setPrices" -> TokenPricing.SetPrices(
            p.objList("tiers").map { TokenPriceTier(it.ulong("minimumAmount"), it.ulong("pricePerToken")) },
        )
        else -> throw BridgeException("${p.path}.kind must be \"singlePrice\" or \"setPrices\"")
    }

    // ── Output ─────────────────────────────────────────────────────────

    /** An identifier the SDK holds as base58 text, as hex. */
    private fun hex(base58: String, field: String): String = TokensMarshal.hexOfBase58(base58, field)

    /** `BatchOtherValue`: the whole value as it came ([payload] holds its `type` and `tag` too). */
    fun other(tag: Int, payload: JsonObject): Map<String, Any?> =
        mapOf("type" to "other", "tag" to tag, "json" to payload.toString())

    /** `BatchReceipt`. */
    fun receipt(receipt: VerifiedTransactionReceipt): Map<String, Any?> = mapOf(
        "blockHeight" to receipt.blockHeight.toString(),
        "code" to receipt.code.toDouble(),
        "gasUsed" to receipt.gasUsed.toString(),
    )

    /**
     * `BatchIntent` of `src/types.ts`. `wallet` is the wallet's record when the
     * SDK read all of its fields, `null` otherwise.
     */
    fun intent(intent: BatchIntent): Map<String, Any?> = mapOf(
        "intentId" to intent.intentId,
        "attempts" to intent.attempts.map { mapOf("id" to it.id, "form" to it.form) },
        "state" to state(intent.state),
        "mayStillExecute" to intent.mayStillExecute,
        "neverSent" to intent.neverSent,
        "wallet" to walletRecord(intent),
    )

    private fun state(state: BatchIntent.State): Map<String, Any?> = when (state) {
        BatchIntent.State.Unresolved -> mapOf("type" to "unresolved")
        is BatchIntent.State.Included -> mapOf(
            "type" to "included",
            "attemptId" to state.attemptId,
            "receipt" to receipt(state.receipt),
        )
        BatchIntent.State.FirstNonceConsumed -> mapOf("type" to "firstNonceConsumed")
        is BatchIntent.State.Other -> other(state.tag, state.payload)
    }

    private fun walletRecord(intent: BatchIntent): Map<String, Any?>? {
        val identityId = intent.identityId ?: return null
        val firstContract = intent.firstContract ?: return null
        val nonces = intent.nonces ?: return null
        val held = intent.heldNonces ?: return null
        val consumed = intent.consumedNonces ?: return null
        val notes = intent.notesSpentElsewhere ?: return null
        fun ranges(ranges: List<BatchIntent.NonceRange>) = ranges.map {
            mapOf(
                "contractId" to hex(it.contractId, "a nonce range's contract id"),
                "first" to it.first.toString(),
                "last" to it.last.toString(),
            )
        }
        return mapOf(
            "identityId" to hex(identityId, "the batch's identity id"),
            "firstContract" to hex(firstContract, "the batch's first contract"),
            "nonces" to ranges(nonces),
            "heldNonces" to ranges(held),
            "consumedNonces" to consumed.map {
                mapOf("contractId" to hex(it.contractId, "a consumed nonce's contract id"), "nonce" to it.nonce.toString())
            },
            "notesSpentElsewhere" to notes,
        )
    }

    /** `BatchResult` of `src/tokens.ts`. */
    fun result(result: BatchResult): Map<String, Any?> = mapOf(
        "items" to result.items.map(::item),
        "batchEntries" to result.batchEntries.map(::entry),
        "guarantee" to guarantee(result.guarantee),
        "ownerBalance" to result.ownerBalance?.toString(),
        "metadata" to metadata(result.metadata),
        "receipt" to result.receipt?.let(::receipt),
        "intent" to result.intent?.let(::intent),
        "stateBeforeBlock" to stateBeforeBlock(result.stateBeforeBlock),
    )

    /**
     * `BatchOutcome` of `src/tokens.ts`: the result of a batch that went through, or why the call
     * handed out none, with the wallet writes' two reasons.
     *
     * The batch was sent, so a failure to convert its result (an id in it that is not base58 text)
     * gives `unreadable`, as for a wallet write's evidence ([evidenceOrUnreadable]), and never
     * rejects it.
     */
    fun outcome(outcome: BatchOutcome): Map<String, Any?> = when (outcome) {
        is BatchOutcome.Available -> evidenceOrUnreadable {
            mapOf("kind" to "available", "result" to result(outcome.result))
        }
        WalletWriteEvidenceResult.NotWritten -> mapOf("kind" to "notWritten")
        is WalletWriteEvidenceResult.Unreadable -> unreadable(outcome.reason)
    }

    /** `BatchStateBeforeBlock` of `src/tokens.ts`. */
    private fun stateBeforeBlock(before: StateBeforeBlockVerification): Map<String, Any?> = when (before) {
        StateBeforeBlockVerification.NotInResponse -> mapOf("type" to "notInResponse")
        StateBeforeBlockVerification.NotReadable -> mapOf("type" to "notReadable")
        is StateBeforeBlockVerification.Verified -> mapOf(
            "type" to "verified",
            "items" to before.state.items.map(::item),
            "batchEntries" to before.state.batchEntries.map(::entry),
            "ownerBalance" to before.state.ownerBalance?.toString(),
            "metadata" to metadata(before.state.metadata),
        )
        is StateBeforeBlockVerification.VerifiedBalanceTransfer -> mapOf(
            "type" to "verifiedBalanceTransfer",
            "sender" to identityStateBeforeBlock(before.sender),
            "recipient" to identityStateBeforeBlock(before.recipient),
            "ownerBalance" to before.ownerBalance?.toString(),
            "metadata" to metadata(before.metadata),
        )
        is StateBeforeBlockVerification.VerifiedIdentity -> mapOf(
            "type" to "verifiedIdentity",
            "identity" to identityStateBeforeBlock(before.identity),
            "ownerBalance" to before.ownerBalance?.toString(),
            "metadata" to metadata(before.metadata),
        )
        is StateBeforeBlockVerification.VerifiedEntries -> mapOf(
            "type" to "verifiedEntries",
            "entries" to before.entries.map(::entry),
            "ownerBalance" to before.ownerBalance?.toString(),
            "metadata" to metadata(before.metadata),
        )
        is StateBeforeBlockVerification.Other -> other(before.tag, before.payload)
    }

    /**
     * `RefusalStateAroundBlock` of `src/types.ts`: each side as the state
     * before a block crosses (`BatchStateBeforeBlock`).
     */
    fun refusalStateAroundBlock(state: RefusalStateAroundBlock): Map<String, Any?> = mapOf(
        "before" to stateBeforeBlock(state.before),
        "after" to stateBeforeBlock(state.after),
    )

    /** `BatchIdentityStateBeforeBlock` of `src/tokens.ts`. */
    private fun identityStateBeforeBlock(identity: IdentityStateBeforeBlock): Map<String, Any?> = mapOf(
        "identityId" to hex(identity.identityId, "an identity's id in the state before the block"),
        "balance" to identity.balance?.toString(),
        "revision" to identity.revision?.toString(),
    )

    /** `WaitEvidence` of `src/tokens.ts`: what Rust verified beside a typed write's value. */
    fun waitEvidence(evidence: WaitEvidence): Map<String, Any?> = mapOf(
        "guarantee" to guarantee(evidence.guarantee),
        "executionProved" to evidence.executionProved,
        "ownerBalance" to evidence.ownerBalance?.toString(),
        "metadata" to metadata(evidence.metadata),
        "receipt" to evidence.receipt?.let(::receipt),
        "stateBeforeBlock" to stateBeforeBlock(evidence.stateBeforeBlock),
    )

    /**
     * `WalletWriteResult` of `src/tokens.ts`: a wallet write's [value], already in its plain shape,
     * beside its evidence. The write succeeded: nothing in converting the evidence turns it into a
     * failure ([walletWriteEvidence]).
     */
    fun walletWriteResult(value: Any?, evidence: WalletWriteEvidenceResult): Map<String, Any?> =
        mapOf("value" to value, "evidence" to walletWriteEvidence(evidence))

    /**
     * `WalletWriteEvidenceResult` of `src/tokens.ts`: the steps of a wallet write's evidence in
     * the order they came, or why the call handed out none. A step's name and an absent reason
     * the SDK does not know pass on as they came.
     *
     * Evidence the SDK read but this module cannot convert (an id in it that is not base58 text)
     * gives `unreadable`, as evidence the SDK cannot read does ([evidenceOrUnreadable]).
     */
    fun walletWriteEvidence(result: WalletWriteEvidenceResult): Map<String, Any?> = when (result) {
        is WalletWriteEvidenceResult.Available -> evidenceOrUnreadable {
            mapOf("kind" to "available", "steps" to result.evidence.steps.map(::walletWriteStep))
        }
        WalletWriteEvidenceResult.NotWritten -> mapOf("kind" to "notWritten")
        is WalletWriteEvidenceResult.Unreadable -> unreadable(result.reason)
    }

    /**
     * `WaitEvidenceResult` of `src/tokens.ts`: a typed write's one wait (the votes signed with a
     * stored voting key), or why the call handed out none, with the wallet writes' two reasons.
     *
     * The vote went through, so a failure to convert its evidence (an identity id in the state
     * before the block that is not base58 text) gives `unreadable`, as for a wallet write
     * ([evidenceOrUnreadable]), and never rejects it.
     */
    fun waitEvidenceResult(result: WaitEvidenceResult): Map<String, Any?> = when (result) {
        is WaitEvidenceResult.Available -> evidenceOrUnreadable {
            mapOf("kind" to "available", "evidence" to waitEvidence(result.evidence))
        }
        WalletWriteEvidenceResult.NotWritten -> mapOf("kind" to "notWritten")
        is WalletWriteEvidenceResult.Unreadable -> unreadable(result.reason)
    }

    /**
     * What [convert] gives, or `unreadable` with why it failed: a write's evidence, or a batch's
     * result ([outcome]), which follows the same rule. The write the evidence belongs to
     * succeeded, so a failure to convert its evidence never fails it: without this, the
     * [BridgeException] of an id that is not base58 text (or any other failure) would reject the
     * promise of a paid write with no payment class, which reads as a refusal before anything
     * was sent.
     *
     * The rule is the Kotlin SDK's for its own evidence (`walletWriteEvidenceOf`, inside
     * `readingPaidOutput`): a [CancellationException] passes through unchanged; every other
     * failure, an [Error] such as an [OutOfMemoryError] included, is the evidence's and not the
     * write's. `readingPaidOutput` gives such a failure Rust's handback class instead of none;
     * this module cannot build that error, and `unreadable` keeps the write's value, which says
     * more. Only a failure to build the `unreadable` result itself escapes, as in the SDK.
     */
    internal fun evidenceOrUnreadable(convert: () -> Map<String, Any?>): Map<String, Any?> =
        try {
            convert()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Throwable) {
            unreadable("the module could not convert what the SDK read: $e")
        }

    private fun unreadable(reason: String): Map<String, Any?> = mapOf("kind" to "unreadable", "reason" to reason)

    private fun walletWriteStep(step: StepEvidence): Map<String, Any?> = mapOf(
        "step" to step.step.name,
        "wait" to when (val wait = step.wait) {
            is StepWait.Waited -> mapOf("kind" to "waited", "evidence" to waitEvidence(wait.evidence))
            is StepWait.Absent -> mapOf("kind" to "absent", "reason" to absentWait(wait.reason))
        },
    )

    private fun absentWait(reason: AbsentWait): Map<String, Any?> = when (reason) {
        AbsentWait.EarlierResultAdopted -> mapOf("type" to "earlierResultAdopted")
        AbsentWait.ProvedByLaterRead -> mapOf("type" to "provedByLaterRead")
        AbsentWait.EffectProvedByLaterRead -> mapOf("type" to "effectProvedByLaterRead")
        is AbsentWait.Other -> other(reason.tag, reason.payload)
    }

    private fun guarantee(guarantee: ProofGuarantee): Map<String, Any?> = when (guarantee) {
        ProofGuarantee.ExecutionProved -> mapOf("type" to "executionProved")
        ProofGuarantee.AffectedState -> mapOf("type" to "affectedState")
        is ProofGuarantee.Other -> other(guarantee.tag, guarantee.payload)
    }

    private fun item(item: BatchItemResult): Map<String, Any?> = mapOf(
        "itemIndex" to item.itemIndex.toDouble(),
        "kind" to itemKind(item.kind),
        "entries" to item.entries.map(::entry),
    )

    private fun metadata(metadata: BatchResponseMetadata): Map<String, Any?> = mapOf(
        "height" to metadata.height.toString(),
        "coreChainLockedHeight" to metadata.coreChainLockedHeight.toDouble(),
        "epoch" to metadata.epoch.toDouble(),
        "timeMs" to metadata.timeMs.toString(),
        "protocolVersion" to metadata.protocolVersion.toDouble(),
        "chainId" to metadata.chainId,
    )

    /** `BatchItemKind`: a typed kind by its name. */
    private fun itemKind(kind: BatchItemKind): Map<String, Any?> {
        val name = when (kind) {
            BatchItemKind.DocumentCreate -> "documentCreate"
            BatchItemKind.DocumentReplace -> "documentReplace"
            BatchItemKind.DocumentDelete -> "documentDelete"
            BatchItemKind.DocumentTransfer -> "documentTransfer"
            BatchItemKind.DocumentUpdatePrice -> "documentUpdatePrice"
            BatchItemKind.DocumentPurchase -> "documentPurchase"
            BatchItemKind.DocumentIndexOnlyDelete -> "documentIndexOnlyDelete"
            BatchItemKind.DocumentErase -> "documentErase"
            BatchItemKind.TokenBurn -> "tokenBurn"
            BatchItemKind.TokenMint -> "tokenMint"
            BatchItemKind.TokenTransfer -> "tokenTransfer"
            BatchItemKind.TokenFreeze -> "tokenFreeze"
            BatchItemKind.TokenUnfreeze -> "tokenUnfreeze"
            BatchItemKind.TokenDestroyFrozenFunds -> "tokenDestroyFrozenFunds"
            BatchItemKind.TokenClaim -> "tokenClaim"
            BatchItemKind.TokenEmergencyAction -> "tokenEmergencyAction"
            BatchItemKind.TokenConfigUpdate -> "tokenConfigUpdate"
            BatchItemKind.TokenDirectPurchase -> "tokenDirectPurchase"
            BatchItemKind.TokenSetPriceForDirectPurchase -> "tokenSetPriceForDirectPurchase"
            BatchItemKind.TokenShield -> "tokenShield"
            BatchItemKind.TokenUnshield -> "tokenUnshield"
            BatchItemKind.TokenShieldedTransfer -> "tokenShieldedTransfer"
            BatchItemKind.TokenMintToPool -> "tokenMintToPool"
            BatchItemKind.TokenBurnFromPool -> "tokenBurnFromPool"
            BatchItemKind.TokenClaimToPool -> "tokenClaimToPool"
            BatchItemKind.TokenDirectPurchaseToPool -> "tokenDirectPurchaseToPool"
            is BatchItemKind.Other -> return other(kind.tag, kind.payload)
        }
        return mapOf("type" to name)
    }

    private fun entry(entry: StateEntry): Map<String, Any?> = mapOf("key" to key(entry.key), "state" to state(entry.state))

    private fun key(key: StateKey): Map<String, Any?> = when (key) {
        is StateKey.Document -> mapOf(
            "type" to "document",
            "contractId" to hex(key.contractId, "a document key's contract id"),
            "documentType" to key.documentType,
            "documentId" to hex(key.documentId, "a document key's document id"),
            "contested" to key.contested,
        )
        is StateKey.IndexOnly -> mapOf(
            "type" to "indexOnly",
            "contractId" to hex(key.contractId, "an index key's contract id"),
            "documentType" to key.documentType,
            "path" to key.path,
            "key" to key.key,
        )
        is StateKey.TokenBalance -> mapOf(
            "type" to "tokenBalance",
            "tokenId" to hex(key.tokenId, "a token key's token id"),
            "identityId" to hex(key.identityId, "a token key's identity id"),
        )
        is StateKey.TokenInfo -> mapOf(
            "type" to "tokenInfo",
            "tokenId" to hex(key.tokenId, "a token key's token id"),
            "identityId" to hex(key.identityId, "a token key's identity id"),
        )
        is StateKey.TokenHistoryDocument -> mapOf(
            "type" to "tokenHistoryDocument",
            "tokenId" to hex(key.tokenId, "a token key's token id"),
            "documentType" to key.documentType,
            "documentId" to hex(key.documentId, "a token history key's document id"),
        )
        is StateKey.TokenDirectPurchasePrice -> mapOf(
            "type" to "tokenDirectPurchasePrice",
            "tokenId" to hex(key.tokenId, "a token key's token id"),
        )
        is StateKey.TokenPoolNullifier -> mapOf(
            "type" to "tokenPoolNullifier",
            "tokenId" to hex(key.tokenId, "a token key's token id"),
            "nullifier" to key.nullifier,
        )
        is StateKey.TokenPoolState -> mapOf(
            "type" to "tokenPoolState",
            "tokenId" to hex(key.tokenId, "a token key's token id"),
        )
        is StateKey.GroupActionSigner -> mapOf(
            "type" to "groupActionSigner",
            "contractId" to hex(key.contractId, "a group key's contract id"),
            "groupPosition" to key.groupPosition.toInt(),
            "actionId" to hex(key.actionId, "a group key's action id"),
            "status" to groupStatus(key.status),
            "signerId" to hex(key.signerId, "a group key's signer id"),
        )
        is StateKey.GroupActionStatusKey -> mapOf(
            "type" to "groupActionStatus",
            "contractId" to hex(key.contractId, "a group key's contract id"),
            "groupPosition" to key.groupPosition.toInt(),
            "actionId" to hex(key.actionId, "a group key's action id"),
        )
        is StateKey.IdentityCreditBalance -> mapOf(
            "type" to "identityCreditBalance",
            "identityId" to hex(key.identityId, "a balance key's identity id"),
        )
        is StateKey.IdentityRevision -> mapOf(
            "type" to "identityRevision",
            "identityId" to hex(key.identityId, "a revision key's identity id"),
        )
        is StateKey.AddressBalance -> mapOf("type" to "addressBalance", "address" to key.address)
        is StateKey.CreditPoolNullifier -> mapOf("type" to "creditPoolNullifier", "nullifier" to key.nullifier)
        is StateKey.Other -> other(key.tag, key.payload)
    }

    /** `BatchGroupActionStatus`. The Kotlin SDK reads a status it does not know as an `other` key or value. */
    private fun groupStatus(status: GroupActionStatus): Map<String, Any?> = when (status) {
        GroupActionStatus.Active -> mapOf("type" to "active")
        GroupActionStatus.Closed -> mapOf("type" to "closed")
    }

    private fun state(state: EntryState): Map<String, Any?> = when (state) {
        is EntryState.Value -> mapOf("type" to "value", "value" to value(state.value))
        EntryState.Absent -> mapOf("type" to "absent")
        is EntryState.Commitment -> mapOf(
            "type" to "commitment",
            "stored" to state.stored,
            "matchesItem" to state.matchesItem,
        )
        is EntryState.Other -> other(state.tag, state.payload)
    }

    private fun value(value: StateValue): Map<String, Any?> = when (value) {
        is StateValue.Document -> mapOf("type" to "document", "json" to value.document.toString())
        is StateValue.Credits -> mapOf("type" to "credits", "credits" to value.credits.toString())
        is StateValue.TokenAmount -> mapOf("type" to "tokenAmount", "amount" to value.amount.toString())
        is StateValue.TokenInfo -> mapOf("type" to "tokenInfo", "frozen" to value.frozen)
        is StateValue.TokenPricingSchedule -> mapOf(
            "type" to "tokenPricingSchedule",
            "pricing" to when (val pricing = value.pricing) {
                is TokenPricing.SinglePrice -> mapOf("type" to "singlePrice", "price" to pricing.price.toString())
                is TokenPricing.SetPrices -> mapOf(
                    "type" to "setPrices",
                    "tiers" to pricing.prices.map {
                        mapOf("minimumAmount" to it.amount.toString(), "pricePerToken" to it.price.toString())
                    },
                )
            },
        )
        is StateValue.GroupSignerPower -> mapOf(
            "type" to "groupSignerPower",
            "memberPower" to value.memberPower.toDouble(),
            "totalPower" to value.totalPower?.toDouble(),
        )
        is StateValue.GroupStatus -> mapOf("type" to "groupActionStatus", "status" to groupStatus(value.status))
        is StateValue.RawBytes -> mapOf("type" to "rawBytes", "bytes" to value.bytes)
        is StateValue.Revision -> mapOf("type" to "revision", "revision" to value.revision.toString())
        is StateValue.AddressFunds -> mapOf(
            "type" to "addressFunds",
            "nonce" to value.nonce.toDouble(),
            "balance" to value.balance.toString(),
        )
        is StateValue.Other -> other(value.tag, value.payload)
    }
}
