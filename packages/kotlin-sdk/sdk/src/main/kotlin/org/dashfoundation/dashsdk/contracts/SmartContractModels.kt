@file:OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)

package org.dashfoundation.dashsdk.contracts

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonClassDiscriminator
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject

// The types of contracts with code (protocol version 17), read from and written to the JSON the
// types of `dpp::smart_contract` define. Rust decides every value; these types only carry it.
// Identifiers are base58 strings, bytes base64 strings and times milliseconds since the Unix
// epoch. `packages/rs-dpp/src/smart_contract/golden.json` holds a sample of every shape. Names
// follow the Swift SDK (`SwiftDashSDK/SmartContracts/SmartContractModels.swift`).

/** Something of value a contract can hold. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractAsset {
    @Serializable
    @SerialName("credits")
    data object Credits : ContractAsset

    @Serializable
    @SerialName("token")
    data class Token(val tokenId: String) : ContractAsset
}

/** An amount of an asset. */
@Serializable
data class ContractAmount(val asset: ContractAsset, val amount: ULong)

/** A right the signer of a call gives the contract. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractRight {
    /** To move up to this much of an asset from the signer to itself. */
    @Serializable
    @SerialName("pull")
    data class Pull(val amount: ContractAmount) : ContractRight
}

/**
 * A call of a contract's method.
 *
 * @param arguments in the order the method takes them. [contractIdentifier], [contractBytes],
 *   [contractInteger] and [contractFloat] write what JSON has no value for.
 * @param maxFee the most the call may cost in credits, beside its [deposits]. The identity must
 *   hold it.
 * @param maxUnits the most computation units it may use; null allows as many as the network does.
 * @param version the version to call, while it is supported; null calls the active one.
 * @param deposits what is given to the contract with the call.
 * @param rights what the contract may take from the identity.
 */
@Serializable
data class ContractCall(
    val method: String,
    val arguments: List<JsonElement> = emptyList(),
    val maxFee: ULong,
    val maxUnits: ULong? = null,
    val version: UInt? = null,
    val deposits: List<ContractAmount> = emptyList(),
    val rights: List<ContractRight> = emptyList(),
)

/** The identifier [id] (base58) as an argument of a call. */
fun contractIdentifier(id: String): JsonElement = tagged("\$identifier", JsonPrimitive(id))

/** The bytes [base64] writes, as an argument of a call. */
fun contractBytes(base64: String): JsonElement = tagged("\$bytes", JsonPrimitive(base64))

/** An integer of up to 128 bits as an argument of a call. */
fun contractInteger(value: java.math.BigInteger): JsonElement =
    tagged("\$integer", JsonPrimitive(value.toString()))

/** A float as an argument of a call: a whole number would otherwise be an integer. */
fun contractFloat(value: Double): JsonElement = tagged("\$float", JsonPrimitive(value))

private fun tagged(tag: String, value: JsonPrimitive) = buildJsonObject { put(tag, value) }

/**
 * What a call that succeeded left.
 *
 * @param returned what the method returned; null when no receipt tells, as the contract keeps
 *   none or the value is too long for one. Identifiers are base58 strings, bytes base64, and an
 *   integer beyond 2^53 - 1 a string of digits.
 * @param receipt the call's receipt, for a contract that keeps them.
 */
@Serializable
data class ContractCallResult(
    val returned: JsonElement? = null,
    val receiptId: String,
    val receipt: ContractReceipt? = null,
)

/** What the code of a contract may ask the network for. */
@Serializable
enum class ContractCapability {
    @SerialName("readDocuments") READ_DOCUMENTS,
    @SerialName("writeDocuments") WRITE_DOCUMENTS,
    @SerialName("credits") CREDITS,
    @SerialName("tokens") TOKENS,
    @SerialName("issueTokens") ISSUE_TOKENS,
    @SerialName("callContracts") CALL_CONTRACTS,
    @SerialName("jobs") JOBS,
    @SerialName("readPermissions") READ_PERMISSIONS,
    @SerialName("randomness") RANDOMNESS,
    @SerialName("freeze") FREEZE,
}

/** What a contract takes with a call, or without one, and the bucket it goes to. */
@Serializable
data class ContractDepositPolicy(
    val credits: Boolean,
    val tokens: ContractTokenDeposits,
    val bucket: String,
)

/** The tokens a contract takes. */
@Serializable(with = ContractTokenDepositsSerializer::class)
sealed interface ContractTokenDeposits {
    data object None : ContractTokenDeposits
    data object Any : ContractTokenDeposits
    data class Listed(val tokenIds: List<String>) : ContractTokenDeposits
}

/** What makes one version of a contract: its modules, methods and predicates, and its policy. */
@Serializable
data class ContractManifest(
    @SerialName("\$formatVersion") val formatVersion: String,
    val abiVersion: Int,
    val modules: List<Module>,
    val methods: List<Method>,
    val predicates: List<Predicate>,
    val capabilities: List<ContractCapability>,
    val policy: Policy,
) {
    /** One WebAssembly module, by the SHA-256 of its bytes. */
    @Serializable
    data class Module(
        val name: String,
        val codeHash: String,
        val exports: List<String>,
        val dependencies: List<String>,
    )

    /** A method, who may call it, and whether it runs while the contract froze itself. */
    @Serializable
    data class Method(
        val name: String,
        val module: String,
        val export: String,
        val callers: Callers,
        val deposits: ContractDepositPolicy,
        val whileFrozen: Boolean,
    )

    @Serializable
    data class Callers(val identities: Boolean, val contracts: Boolean, val jobs: Boolean)

    /** A function that decides whether documents of a type may be written. */
    @Serializable
    data class Predicate(
        val documentType: String,
        val action: DocumentAction,
        val module: String,
        val export: String,
        val maxUnits: ULong,
    )

    @Serializable
    enum class DocumentAction {
        @SerialName("create") CREATE,
        @SerialName("replace") REPLACE,
        @SerialName("delete") DELETE,
        @SerialName("transfer") TRANSFER,
        @SerialName("updatePrice") UPDATE_PRICE,
        @SerialName("purchase") PURCHASE,
    }

    /** The rules a version runs under. */
    @Serializable
    data class Policy(
        val update: UpdatePolicy,
        /** How long before a version changes the contract promises to announce it. */
        val noticeMs: ULong,
        val receipts: ReceiptPolicy,
        val deposits: ContractDepositPolicy,
    )

    /** Who may replace a version. */
    @Serializable
    enum class UpdatePolicy {
        @SerialName("owner") OWNER,
        @SerialName("ownerWithContractApproval") OWNER_WITH_CONTRACT_APPROVAL,
        @SerialName("never") NEVER,
    }

    /** Which receipts are kept, and for how long. */
    @Serializable(with = ReceiptPolicySerializer::class)
    sealed interface ReceiptPolicy {
        data object Keep : ReceiptPolicy
        data object Discard : ReceiptPolicy
        data class KeepFor(val milliseconds: ULong) : ReceiptPolicy
    }
}

/** What the evonodes can do to a contract, when more than two thirds of them back it. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractNetworkAction {
    /** Its code stops running until it is unfrozen. */
    @Serializable
    @SerialName("freeze")
    data object Freeze : ContractNetworkAction

    @Serializable
    @SerialName("unfreeze")
    data object Unfreeze : ContractNetworkAction

    /** Its code never runs again, and what it held and its documents are removed. */
    @Serializable
    @SerialName("wipe")
    data object Wipe : ContractNetworkAction

    /** Moves tokens of another issuer out of a wiped contract. */
    @Serializable
    @SerialName("recoverTokens")
    data class RecoverTokens(val recovery: Recovery) : ContractNetworkAction

    @Serializable
    data class Recovery(
        val bucket: String,
        val tokenId: String,
        val amount: ULong,
        val recipientId: String,
    )
}

/** What the owner of a contract says about one of its versions. */
@Serializable
enum class ContractVersionStatus {
    /** It still runs, and its owner warns against using it. */
    @SerialName("deprecated") DEPRECATED,

    /** It can no longer be called, once the notice the contract promised has passed. */
    @SerialName("unsupported") UNSUPPORTED,
}

/** What an identity can do with a contract that has code, beside calling it ([ContractCall]). */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface SmartContractAction {
    /** Stores modules (base64) for a later [Deploy], when one transition cannot carry them all. */
    @Serializable
    @SerialName("storeCode")
    data class StoreCode(val modules: List<String>) : SmartContractAction

    /** Deploys a version, which activates once the evonodes are ready to run it. */
    @Serializable
    @SerialName("deploy")
    data class Deploy(
        val manifest: ContractManifest,
        /** The modules (base64) of the manifest the contract has not stored yet. */
        val modules: List<String> = emptyList(),
    ) : SmartContractAction

    @Serializable
    @SerialName("cancelPendingVersion")
    data class CancelPendingVersion(val version: UInt) : SmartContractAction

    @Serializable
    @SerialName("setVersionStatus")
    data class SetVersionStatus(val version: UInt, val status: ContractVersionStatus) :
        SmartContractAction

    /** Cancels a scheduled call, as the identity it names as its cancel authority. */
    @Serializable
    @SerialName("cancelJob")
    data class CancelJob(val jobId: String) : SmartContractAction

    /** Gives the contract something without calling it. */
    @Serializable
    @SerialName("deposit")
    data class Deposit(val bucket: String, val amounts: List<ContractAmount>) : SmartContractAction

    /** Opens a poll of the evonodes about an action against the contract. Anybody may. */
    @Serializable
    @SerialName("proposeNetworkAction")
    data class ProposeNetworkAction(val networkAction: ContractNetworkAction) : SmartContractAction
}

/** Which versions of a contract run and wait, and whether its code may run at all. */
@Serializable
data class ContractExecutionState(
    @SerialName("\$formatVersion") val formatVersion: String,
    /** The version new calls run; null until the first one activates. */
    val activeVersion: UInt?,
    val lastVersion: UInt,
    val pending: PendingContractVersion?,
    /** The longest notice the contract promised. */
    val noticeMs: ULong,
    val frozenByContract: Boolean,
    val frozenByNetwork: Boolean,
    val wiped: Boolean,
    /** The hash of the manifest the contract's code approved as its next version. */
    val approvedManifest: String?,
)

/** The version that waits for the evonodes, and then for its time to come. */
@Serializable
data class PendingContractVersion(
    val version: UInt,
    val manifestHash: String,
    val deployedAtMs: ULong,
    /** Null until enough evonodes are ready. */
    val activatesAtMs: ULong?,
)

/** One version of a contract. */
@Serializable
data class ContractVersion(
    @SerialName("\$formatVersion") val formatVersion: String,
    val manifest: ContractManifest,
    val deployedAtMs: ULong,
    val activatedAtMs: ULong?,
    /** Its owner warns against using it. */
    val deprecated: Boolean,
    /** The block time from which it can no longer be called. */
    val unsupportedFromMs: ULong?,
)

/** What one call or run of a job did. */
@Serializable
data class ContractReceipt(
    @SerialName("\$formatVersion") val formatVersion: String,
    val invocation: ContractInvocation,
    /** The version that ran. */
    val version: UInt,
    val method: String,
    val outcome: ContractCallOutcome,
    /** The computation units it used. */
    val units: ULong,
    /** What it cost in credits, before the receipt itself was stored. */
    val fee: ULong,
    val blockHeight: ULong,
    val blockTimeMs: ULong,
    val coreBlockHeight: UInt,
    /** The block time it is deleted at; null keeps it until the contract deletes it. */
    val expiresAtMs: ULong?,
)

/** What started an invocation. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractInvocation {
    @Serializable
    @SerialName("transaction")
    data class Transaction(val identityId: String, val nonce: ULong) : ContractInvocation

    /** Attempt [attempt] (from 1) at run [run] (from 0) of a scheduled call. */
    @Serializable
    @SerialName("job")
    data class Job(val jobId: String, val run: ULong, val attempt: Int) : ContractInvocation
}

/** How an invocation ended. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractCallOutcome {
    @Serializable
    @SerialName("succeeded")
    data class Succeeded(val returned: ContractReturnedValue) : ContractCallOutcome

    /** Nothing it did was kept, and it was paid for. */
    @Serializable
    @SerialName("failed")
    data class Failed(val failure: ContractCallFailure) : ContractCallOutcome
}

/** What a method returned, encoded (base64), or its hash when a receipt cannot hold it. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractReturnedValue {
    @Serializable
    @SerialName("bytes")
    data class Bytes(val bytes: String) : ContractReturnedValue

    @Serializable
    @SerialName("hash")
    data class Hash(val length: UInt, val sha256: String) : ContractReturnedValue
}

/** Why a call failed. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractCallFailure {
    @Serializable
    @SerialName("outOfUnits")
    data object OutOfUnits : ContractCallFailure

    @Serializable
    @SerialName("outOfFee")
    data object OutOfFee : ContractCallFailure

    @Serializable
    @SerialName("stackOverflow")
    data object StackOverflow : ContractCallFailure

    @Serializable
    @SerialName("outOfMemory")
    data object OutOfMemory : ContractCallFailure

    /** It panicked, or did something WebAssembly refuses. */
    @Serializable
    @SerialName("trapped")
    data object Trapped : ContractCallFailure

    /** The network refused something it asked for. */
    @Serializable
    @SerialName("request")
    data class Request(val refusal: ContractRefusal) : ContractCallFailure

    /** The contract, or one it called, rejected the call with an error of its own. */
    @Serializable
    @SerialName("rejected")
    data class Rejected(val contractId: String, val code: UInt, val message: String) :
        ContractCallFailure

    /** A rule every transaction goes by refused it, with this consensus error. */
    @Serializable
    @SerialName("refused")
    data class Refused(val code: UInt) : ContractCallFailure

    /**
     * Every rule allowed what a scheduled call asked for, and Platform could not do it all the
     * same.
     */
    @Serializable
    @SerialName("internal")
    data object Internal : ContractCallFailure
}

/** Why the network refused something: a name, and the consensus error where one is the reason. */
@Serializable
data class ContractRefusal(@SerialName("\$type") val name: String, val code: UInt? = null)

/** A call a contract scheduled. */
@Serializable
data class ContractJob(
    @SerialName("\$formatVersion") val formatVersion: String,
    val targetContractId: String,
    val method: String,
    /** The encoded arguments (base64). */
    val arguments: String,
    /** The block time the current run is planned for. */
    val plannedForMs: ULong,
    /** The block time of the current run, or of its next attempt. */
    val dueAtMs: ULong,
    /** Null runs it once. */
    val periodMs: ULong?,
    /** The bucket of the contract that pays for each run. */
    val payerBucket: String,
    val maxFee: ULong,
    val onFailure: ContractJobOnFailure,
    /** The identity that may cancel it, beside the contract that scheduled it. */
    val cancelAuthority: String?,
    /** How many runs came before the current one. */
    val run: ULong,
    /** How many attempts the current run has had. */
    val attempts: Int,
)

/** What becomes of a job whose run failed. */
@Serializable(with = ContractJobOnFailureSerializer::class)
sealed interface ContractJobOnFailure {
    /** The job is removed. */
    data object Drop : ContractJobOnFailure

    /** The run is given up. */
    data object Skip : ContractJobOnFailure

    /** The run is tried again, [attempts] times at most with the first. */
    @Serializable
    data class Retry(val attempts: Int, val intervalMs: ULong, val then: AfterRetries) :
        ContractJobOnFailure

    @Serializable
    enum class AfterRetries {
        @SerialName("drop") DROP,
        @SerialName("skip") SKIP,
    }
}

/** What the evonodes vote on about a contract. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractPollSubject {
    /** Whether the voter's node is ready to run this version. */
    @Serializable
    @SerialName("versionReady")
    data class VersionReady(val version: UInt, val manifestHash: String) : ContractPollSubject

    /** Whether the network should act against the contract. */
    @Serializable
    @SerialName("networkAction")
    data class NetworkAction(
        val proposerId: String,
        val nonce: ULong,
        val action: ContractNetworkAction,
    ) : ContractPollSubject
}

/** Which polls a listing of the open ones holds. */
@Serializable
enum class ContractPollKind {
    @SerialName("versionReady") VERSION_READY,
    @SerialName("networkAction") NETWORK_ACTION,
}

/** A poll of the evonodes about a contract. */
@Serializable
data class ContractPoll(
    @SerialName("\$formatVersion") val formatVersion: String,
    val contractId: String,
    val subject: ContractPollSubject,
    val openedAtMs: ULong,
    /** The block time it closes at without a decision; null for one that stays open. */
    val closesAtMs: ULong?,
    val inFavour: UInt,
    val outcome: ContractPollOutcome,
)

/** How a poll ended. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface ContractPollOutcome {
    @Serializable
    @SerialName("open")
    data object Open : ContractPollOutcome

    @Serializable
    @SerialName("applied")
    data object Applied : ContractPollOutcome

    /** What was decided was no longer possible. */
    @Serializable
    @SerialName("notApplicable")
    data class NotApplicable(val obstacle: ContractRefusal) : ContractPollOutcome

    @Serializable
    @SerialName("expired")
    data object Expired : ContractPollOutcome
}

/** An open poll, as the listing of the open ones has it: also where its next page starts. */
@Serializable
data class OpenContractPoll(val inFavour: UInt, val pollId: String)

/** One evonode's vote in a poll about a contract. */
@Serializable
data class StoredContractVote(
    @SerialName("\$formatVersion") val formatVersion: String,
    val inFavour: Boolean,
    /** How many times the evonode has voted in this poll. */
    val changes: Int,
)

/** What an action on a contract left, as its proof shows it. */
@Serializable
@JsonClassDiscriminator("\$type")
sealed interface SmartContractActionOutcome {
    @Serializable
    @SerialName("called")
    data class Called(val receiptId: String, val receipt: ContractReceipt?) :
        SmartContractActionOutcome

    @Serializable
    @SerialName("codeStored")
    data class CodeStored(val hashes: List<String>) : SmartContractActionOutcome

    @Serializable
    @SerialName("stateChanged")
    data class StateChanged(val state: ContractExecutionState) : SmartContractActionOutcome

    @Serializable
    @SerialName("versionChanged")
    data class VersionChanged(val version: UInt, val info: ContractVersion) :
        SmartContractActionOutcome

    @Serializable
    @SerialName("jobCancelled")
    data class JobCancelled(val jobId: String) : SmartContractActionOutcome

    @Serializable
    @SerialName("deposited")
    data class Deposited(val bucket: String, val balances: List<Balance>) :
        SmartContractActionOutcome

    @Serializable
    @SerialName("actionProposed")
    data class ActionProposed(val pollId: String, val poll: ContractPoll) :
        SmartContractActionOutcome

    /** How much of an asset a bucket holds. */
    @Serializable
    data class Balance(val asset: ContractAsset, val balance: ULong)
}
