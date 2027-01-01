package org.dashfoundation.dashsdk.batch

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject

/**
 * Final values at [metadata]'s height, in wire order. Several items may
 * report the same final value. Only [receipt] proves inclusion and execution.
 * Its absence leaves execution unproved, even with an affected-state proof.
 * [stateBeforeBlock] holds what the same keys held at the block before, when
 * the node proved it.
 */
data class BatchResult(
    val items: List<BatchItemResult>,
    val batchEntries: List<StateEntry>,
    val guarantee: ProofGuarantee,
    val ownerBalance: ULong?,
    val metadata: BatchResponseMetadata,
    val receipt: VerifiedTransactionReceipt?,
    val intent: BatchIntent?,
    val stateBeforeBlock: StateBeforeBlockVerification = StateBeforeBlockVerification.NotInResponse,
)

/**
 * What a batch call whose native call succeeded handed back: the [BatchResult], or why there is
 * none to read. Its two reasons are the other writes' own, [WalletWriteEvidenceResult.NotWritten]
 * and [WalletWriteEvidenceResult.Unreadable]. Port of Swift's
 * `Result<BatchResult, WaitEvidenceError>`.
 *
 * A returned outcome means that the batch was signed and sent, and that its wait came back with no
 * refusal: the call's result code alone says so, and nothing about the outcome takes that back.
 * Never sign its items again, whichever case it is. Only [BatchResult.receipt] proves execution,
 * so a batch whose outcome did not read may still be unresolved: [listPendingBatches] shows
 * whether the wallet still holds it. Match it with all three cases (or an `else`):
 *
 * ```kotlin
 * when (val outcome = manager.executeBatch(walletId, identityId, items)) {
 *     is BatchOutcome.Available -> show(outcome.result)
 *     WalletWriteEvidenceResult.NotWritten -> log("the batch went through; no outcome came back")
 *     is WalletWriteEvidenceResult.Unreadable -> log("the batch went through; ${outcome.reason}")
 * }
 * ```
 */
sealed interface BatchOutcome {
    /** The result the call wrote. */
    data class Available(val result: BatchResult) : BatchOutcome
}

/**
 * What the node's answer says of the state the batch's keys held at the
 * block before the one [BatchResult.metadata] names. Rust verified it; this
 * type only carries it. A missing or unread before side is an ordinary result.
 */
sealed interface StateBeforeBlockVerification {
    /**
     * The node did not prove it: the wait reached the node after the block
     * was finalized, the node was at its limits, it was not asked for, or the
     * protocol version is before 16.
     */
    data object NotInResponse : StateBeforeBlockVerification

    /** The answer carried a proof this build has no reader for. Nothing of it was verified. */
    data object NotReadable : StateBeforeBlockVerification

    /**
     * A batch of document and token items, verified against its own block's
     * quorum signature, in the shape of the batch outcome's final state.
     */
    data class Verified(val state: BatchStateBeforeBlock) : StateBeforeBlockVerification

    /** A credit transfer between two identities: both balances. */
    data class VerifiedBalanceTransfer(
        val sender: IdentityStateBeforeBlock,
        val recipient: IdentityStateBeforeBlock,
        val ownerBalance: ULong?,
        val metadata: BatchResponseMetadata,
    ) : StateBeforeBlockVerification

    /** A top-up or a credit withdrawal of an identity. */
    data class VerifiedIdentity(
        val identity: IdentityStateBeforeBlock,
        val ownerBalance: ULong?,
        val metadata: BatchResponseMetadata,
    ) : StateBeforeBlockVerification

    /** Every other kind read: one entry per key the proof names. */
    data class VerifiedEntries(
        val entries: List<StateEntry>,
        val ownerBalance: ULong?,
        val metadata: BatchResponseMetadata,
    ) : StateBeforeBlockVerification

    /** A value this SDK version does not model, with its whole native object. */
    data class Other(val tag: Int, val payload: JsonObject) : StateBeforeBlockVerification
}

/**
 * The state of a refused transition's keys around the block that refused it
 * after its signer paid, as Rust verified it beside the refusal's receipt
 * ([org.dashfoundation.dashsdk.errors.DashSdkError.refusalStateAroundBlock]).
 * [before] is what those keys held at the block before the receipt's block,
 * [after] what they held at the receipt's block, each one of the verified
 * cases of [StateBeforeBlockVerification] with its own block's metadata. The
 * pair shows what the block changed in those keys, the other transitions of
 * that block included; the cost of the refusal alone is the receipt's
 * [VerifiedTransactionReceipt.gasUsed]. This type only carries it.
 */
data class RefusalStateAroundBlock(
    val before: StateBeforeBlockVerification,
    val after: StateBeforeBlockVerification,
)

/**
 * The keys of a batch at the block before the one that executed it, in the
 * shape of [BatchResult]'s final state: one result per item in wire order,
 * the batch's own entries and the signer's balance. [metadata] is of that
 * block: its height is one below [BatchResult.metadata]'s.
 */
data class BatchStateBeforeBlock(
    val items: List<BatchItemResult>,
    val batchEntries: List<StateEntry>,
    val ownerBalance: ULong?,
    val metadata: BatchResponseMetadata,
)

/**
 * An identity's balance and revision at the block before, as the state before
 * a credit transfer, a top-up or a credit withdrawal holds them. Null when the
 * identity had no balance yet, or the kind does not read its revision. The id
 * is base58.
 */
@Serializable
data class IdentityStateBeforeBlock(val identityId: String, val balance: ULong?, val revision: ULong?)

/**
 * The evidence of a typed write's wait: what Rust established beside the
 * value the write returns (`dash_sdk_*_with_wait_result`). [executionProved]
 * is true when the proof binds the execution or a verified receipt reports
 * code 0. Rust verifies the proofs and the receipt; the metadata's `epoch` is
 * reported by the node and is not covered by the quorum signature. This type
 * only carries it.
 */
data class WaitEvidence(
    val guarantee: ProofGuarantee,
    val executionProved: Boolean,
    val ownerBalance: ULong?,
    val metadata: BatchResponseMetadata,
    val receipt: VerifiedTransactionReceipt?,
    val stateBeforeBlock: StateBeforeBlockVerification,
)

/**
 * What a typed write's `...WithWaitResult` call (the votes of [org.dashfoundation.dashsdk.Sdk])
 * handed back of its evidence: the [WaitEvidence], or why there is none to read. Its two reasons
 * are the wallet writes' own, [WalletWriteEvidenceResult.NotWritten] and
 * [WalletWriteEvidenceResult.Unreadable], so both families of writes report a missing or broken
 * evidence the same way; only the evidence differs (one wait here, a list of steps there).
 *
 * It never fails the write: the call's result code alone says that the write succeeded, and
 * nothing about its evidence takes that back. Match it with all three cases (or an `else`):
 *
 * ```kotlin
 * when (val evidence = sdk.decisionProposals.castVoteWithWaitResult(id, choice, proTxHash, key)) {
 *     is WaitEvidenceResult.Available -> show(evidence.evidence)
 *     WalletWriteEvidenceResult.NotWritten -> log("the vote went through; no evidence came back")
 *     is WalletWriteEvidenceResult.Unreadable -> log("the vote went through; ${evidence.reason}")
 * }
 * ```
 */
sealed interface WaitEvidenceResult {
    /** The evidence the call wrote. */
    data class Available(val evidence: WaitEvidence) : WaitEvidenceResult
}

/**
 * A typed write's value with the evidence of its wait, or why there is none, as Rust's
 * `TypedWaitResult` returns it when the evidence reads.
 */
data class TypedWaitResult<T>(val value: T, val evidence: WaitEvidenceResult)

/**
 * The response metadata of a proof. The quorum signature binds its height,
 * time, protocol version, Core chain locked height and chain id; `epoch` is
 * reported by the node and is not covered by it.
 */
@Serializable
data class BatchResponseMetadata(
    val height: ULong,
    val coreChainLockedHeight: UInt,
    val epoch: UInt,
    val timeMs: ULong,
    val protocolVersion: UInt,
    val chainId: String,
)

/** A nonzero code proves an included, paid refusal. It authenticates no node hints. */
@Serializable
data class VerifiedTransactionReceipt(val blockHeight: ULong, val code: UInt, val gasUsed: Long)

data class BatchItemResult(val itemIndex: UInt, val kind: BatchItemKind, val entries: List<StateEntry>)

data class StateEntry(val key: StateKey, val state: EntryState)

sealed interface ProofGuarantee {
    data object ExecutionProved : ProofGuarantee
    data object AffectedState : ProofGuarantee
    data class Other(val tag: Int, val payload: JsonObject) : ProofGuarantee
}

/** Other retains the entire native object, including any original wire_tag. */
sealed interface BatchItemKind {
    data object DocumentCreate : BatchItemKind
    data object DocumentReplace : BatchItemKind
    data object DocumentDelete : BatchItemKind
    data object DocumentTransfer : BatchItemKind
    data object DocumentUpdatePrice : BatchItemKind
    data object DocumentPurchase : BatchItemKind
    data object DocumentIndexOnlyDelete : BatchItemKind
    data object DocumentErase : BatchItemKind
    data object TokenBurn : BatchItemKind
    data object TokenMint : BatchItemKind
    data object TokenTransfer : BatchItemKind
    data object TokenFreeze : BatchItemKind
    data object TokenUnfreeze : BatchItemKind
    data object TokenDestroyFrozenFunds : BatchItemKind
    data object TokenClaim : BatchItemKind
    data object TokenEmergencyAction : BatchItemKind
    data object TokenConfigUpdate : BatchItemKind
    data object TokenDirectPurchase : BatchItemKind
    data object TokenSetPriceForDirectPurchase : BatchItemKind
    data object TokenShield : BatchItemKind
    data object TokenUnshield : BatchItemKind
    data object TokenShieldedTransfer : BatchItemKind
    data object TokenMintToPool : BatchItemKind
    data object TokenBurnFromPool : BatchItemKind
    data object TokenClaimToPool : BatchItemKind
    data object TokenDirectPurchaseToPool : BatchItemKind
    data class Other(val tag: Int, val payload: JsonObject) : BatchItemKind
}

enum class GroupActionStatus { Active, Closed }

/** Identifiers are base58 strings. Byte strings and path segments are hex. */
sealed interface StateKey {
    data class Document(
        val contractId: String,
        val documentType: String,
        val documentId: String,
        val contested: Boolean,
    ) : StateKey

    data class IndexOnly(
        val contractId: String,
        val documentType: String,
        val path: List<String>,
        val key: String,
    ) : StateKey

    data class TokenBalance(val tokenId: String, val identityId: String) : StateKey
    data class TokenInfo(val tokenId: String, val identityId: String) : StateKey
    data class TokenHistoryDocument(
        val tokenId: String,
        val documentType: String,
        val documentId: String,
    ) : StateKey

    data class TokenDirectPurchasePrice(val tokenId: String) : StateKey
    data class TokenPoolNullifier(val tokenId: String, val nullifier: String) : StateKey
    data class TokenPoolState(val tokenId: String) : StateKey
    data class GroupActionSigner(
        val contractId: String,
        val groupPosition: UShort,
        val actionId: String,
        val status: GroupActionStatus,
        val signerId: String,
    ) : StateKey

    data class GroupActionStatusKey(
        val contractId: String,
        val groupPosition: UShort,
        val actionId: String,
    ) : StateKey

    data class IdentityCreditBalance(val identityId: String) : StateKey
    data class IdentityRevision(val identityId: String) : StateKey

    /** A Platform address in its storage form: the type byte, then the hash, hex. */
    data class AddressBalance(val address: String) : StateKey

    /** A nullifier of the shielded credit pool, hex: present once its note is spent. */
    data class CreditPoolNullifier(val nullifier: String) : StateKey
    data class Other(val tag: Int, val payload: JsonObject) : StateKey
}

sealed interface EntryState {
    data class Value(val value: StateValue) : EntryState
    data object Absent : EntryState
    data class Commitment(val stored: String, val matchesItem: Boolean) : EntryState
    data class Other(val tag: Int, val payload: JsonObject) : EntryState
}

sealed interface StateValue {
    data class Document(val document: JsonObject) : StateValue
    data class Credits(val credits: ULong) : StateValue
    data class TokenAmount(val amount: ULong) : StateValue
    data class TokenInfo(val frozen: Boolean) : StateValue
    data class TokenPricingSchedule(val pricing: TokenPricing) : StateValue
    data class GroupSignerPower(val memberPower: UInt, val totalPower: UInt?) : StateValue
    data class GroupStatus(val status: GroupActionStatus) : StateValue
    data class RawBytes(val bytes: String) : StateValue
    data class Revision(val revision: ULong) : StateValue

    /** What a Platform address holds: the nonce of its last spend and its credits. */
    data class AddressFunds(val nonce: UInt, val balance: ULong) : StateValue
    data class Other(val tag: Int, val payload: JsonObject) : StateValue
}
