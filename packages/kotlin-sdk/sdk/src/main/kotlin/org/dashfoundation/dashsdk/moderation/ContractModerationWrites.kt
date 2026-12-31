package org.dashfoundation.dashsdk.moderation

import java.math.BigInteger
import java.util.Base64
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHolding

// The values the wallet's contract fee claim and moderation calls return (protocol version
// 14), decoded from the JSON `platform-wallet-ffi` writes
// (`packages/rs-platform-wallet-ffi/src/contract_fee_claim.rs` and
// `contract_user_moderation.rs`) by [ContractModerationJson]. Names and shapes follow the
// Swift SDK (`SwiftDashSDK/PlatformWallet/ContractFeeClaim.swift` and
// `ContractUserModeration.swift`). Identifiers are base58 strings, times milliseconds, credits
// whole credits. A target's status and a removal record reuse the read types
// ([ContractModerationStatus], [ContractDocumentRemovalEntry]), as the FFI writes them with
// the reads' own writers. Rust decides every value here; these types only carry them.

/**
 * One of a contract's two fee pots. [jsonName] is the name the JSON writes; [ffiTag] the byte
 * `platform_wallet_contract_fee_claim` takes (`CONTRACT_FEE_POT_OWNER` and
 * `CONTRACT_FEE_POT_MODERATORS` in the FFI), which refuses any other.
 */
enum class ContractFeePot(val jsonName: String, internal val ffiTag: Int) {
    /** The pot the contract owner claims. */
    OWNER("owner", 0),

    /** The pot the contract's moderation team claims, for the whole team. */
    MODERATORS("moderators", 1),
}

/** Who a contract's moderators pot belonged to when it was read, which decided who may claim it. */
enum class ContractModeratorsPotTeam(val jsonName: String) {
    /** The contract declares no moderation: nobody claims its moderators pot. */
    NO_MODERATION("noModeration"),

    /** The team the contract's moderation declaration names. */
    DECLARED("declared"),

    /** An elected contract with no seated charter: the interim team its declaration names, which may be nobody. */
    ELECTED_INTERIM("electedInterim"),

    /** An elected contract with a seated charter: the charter's leader and its active members. */
    ELECTED_SEATED("electedSeated"),
}

/**
 * Which identities of one wallet may claim which fee pot of a contract, as Rust read it from
 * the contract and, for an elected contract, from the moderation charters contract. It names
 * who may sign a claim, nothing more: whether the pot holds enough to pay everyone and whether
 * it was already paid out this epoch are Platform's checks at claim time.
 */
data class ContractFeeClaimEligibility(
    /** The contract asked about. */
    val contractId: String,
    /**
     * The wallet's identities that may claim the owner pot: the contract owner, when this
     * wallet holds it, or, for a contract that declares fee shares, the identities that hold
     * a holding of them now.
     */
    val ownerPotClaimants: List<String>,
    /**
     * What a claim of the owner pot would pay each of its claimants, for a contract that
     * declares fee shares (protocol version 16); empty for any other contract. Rust computes
     * each amount from the holding, the pot and the contract. It is what the holding was
     * owed when it was read: a claim is worth sending when that is more than its fee.
     */
    val feeShareOwed: List<ContractFeeShareOwed>,
    /** The wallet's identities that may claim the moderators pot. */
    val moderatorsPotClaimants: List<String>,
    /** Who the moderators pot belongs to. */
    val moderatorsPotTeam: ContractModeratorsPotTeam,
) {
    /** The identities that may claim [pot], as Rust listed them. */
    fun claimants(pot: ContractFeePot): List<String> = when (pot) {
        ContractFeePot.OWNER -> ownerPotClaimants
        ContractFeePot.MODERATORS -> moderatorsPotClaimants
    }
}

/** What a claim of a shared owner pot would pay one identity, as Rust computed it when the holding was read. */
data class ContractFeeShareOwed(
    val identityId: String,
    /** The credits its holding is owed. */
    val owed: ULong,
)

/**
 * What the wait of a claim established about the payout the claim made out of a shared owner
 * pot. Rust decides it from the proof and the receipt. [jsonName] is the name the JSON writes.
 */
enum class ContractSharedOwnerPotPayout(val jsonName: String) {
    /** The claim paid the claimant's holding. */
    HOLDING("holding"),

    /**
     * The claim executed in a block that also records a payout of the whole pot by the
     * claimant: the contract gained its fee shares in that block, and the proof does not say
     * whether this claim was that payout or paid the holding after it. The last claim of
     * [ClaimedContractFees.potAfterClaim] names the claimant and the block's time.
     */
    WHOLE_POT_OR_HOLDING("wholePotOrHolding"),

    /** The proved block holds no receipt of the claim, so nothing is established about a payout. */
    NOT_ESTABLISHED("notEstablished"),
}

/**
 * The state of a shared owner pot beside the pot and the claimant's balance
 * ([ClaimedContractFees.sharedOwnerPot]). It names no amount paid: no proof establishes one
 * for every order of a block's transitions. [ContractFeeClaimEligibility.feeShareOwed] gives
 * what a holding is owed before a claim.
 */
data class ContractSharedOwnerPotClaim(
    /** The identity that claimed, base58. */
    val claimantId: String,
    /** What the wait established about the payout the claim made. */
    val payout: ContractSharedOwnerPotPayout,
    /** The claimant's holding in the proved state; null when it has none: the claim removed one without shares. */
    val holding: ContractFeeShareHolding?,
    /**
     * What the holding is owed again in the proved state: 0 right after a claim that paid
     * it, unless a fee reached the pot later in the block.
     */
    val owed: ULong,
    /** What the holders were ever paid out of the pot, 128 bits wide. */
    val paidOut: BigInteger,
)

/** The balance of one identity after a claim, as the claim's proof shows it. */
data class ContractFeeClaimBalance(
    val identityId: String,
    /** Its balance after the claim, in credits. */
    val balance: ULong,
)

/** A fee pot claim as its proof shows it. */
data class ClaimedContractFees(
    /** The contract whose pot was paid out. */
    val contractId: String,
    /** The pot that was paid out. */
    val pot: ContractFeePot,
    /**
     * The pot as the claim left it, in the shape of the fee pot read: its credits are what
     * the split left over plus any fee collected since, and its last claim is this claim
     * unless the pot was claimed again since.
     */
    val potAfterClaim: ContractFeePotState,
    /**
     * The balance after the claim of every identity the proof shows: every recipient the
     * contract names, or, for a claim by a member of an elected contract's seated team or of
     * a shared owner pot, the claimant alone. In identity id order.
     */
    val balances: List<ContractFeeClaimBalance>,
    /**
     * Set for the owner pot of a contract that shares it among the holders of its fee shares
     * (protocol version 16), null for a pot paid out whole: the claimant's holding and what
     * the wait established about the payout. [potAfterClaim] is then the owner pot in the
     * proved state, and its last claim is the last payout of the whole pot, absent when
     * there was none. Which of the two a claim is follows from what the network held when it
     * took the claim, as Rust read it, not from the contract the caller holds.
     */
    val sharedOwnerPot: ContractSharedOwnerPotClaim?,
)

/**
 * One of the six moderations of an identity on a contract's lists. [ffiTag] is the byte
 * `platform_wallet_contract_user_moderate` takes (`CONTRACT_USER_MODERATION_BAN` to
 * `CONTRACT_USER_MODERATION_CLEAR_WARNINGS` in the FFI), which refuses any other.
 */
enum class ContractUserModerationAction(val jsonName: String, internal val ffiTag: Int) {
    BAN("ban", 0),
    UNBAN("unban", 1),
    SUSPEND("suspend", 2),
    UNSUSPEND("unsuspend", 3),
    WARN("warn", 4),
    CLEAR_WARNINGS("clearWarnings", 5),
}

/** How an identity moderates a contract. */
enum class ContractModeratorRole(val jsonName: String) {
    /** The contract owner. */
    OWNER("owner"),

    /** A moderator the contract appoints beside its owner. */
    APPOINTED_MODERATOR("appointedModerator"),

    /** A moderator the interim of an elected contract appoints, until a team is seated. */
    INTERIM_MODERATOR("interimModerator"),

    /** The leader of an elected contract's seated team. */
    TEAM_LEADER("teamLeader"),

    /** An active member of an elected contract's seated team. */
    TEAM_MEMBER("teamMember"),
}

/** Who must approve the deletion of a settled document of a type (`moderatorAbilities.deleteSettled`). */
data class ContractSettledDeletionRule(
    /** How many members of the seated team must approve, the leader counted. */
    val approvals: Int,
    /** Whether the leader must be among them. */
    val leader: Boolean,
    /** Whether a member the leader added counts only for documents created after its addition. */
    val approversPredateDocument: Boolean,
)

/** What a moderator may do to the documents of one document type, as Rust read it from the contract. */
data class ContractDocumentTypeModerationOffer(
    val documentTypeName: String,
    /** Delete one of its documents alone, within the window when there is one. */
    val delete: Boolean,
    /**
     * The window in seconds after a document's last modification within which a moderator
     * deletes it alone; null when there is no limit.
     */
    val deleteWithinSeconds: Long?,
    /** Restore one of its documents a moderator deleted. */
    val restore: Boolean,
    /** The fields only moderators write that this moderator may change. */
    val changeableFields: List<String>,
    /** For a seated team's member, the rule a proposed deletion of a settled document must meet; null when it may propose none. */
    val settledDeletion: ContractSettledDeletionRule?,
)

/** What one identity of a wallet may do on a contract as its moderator. */
data class ContractIdentityModerationOffer(
    val identityId: String,
    val role: ContractModeratorRole,
    /** The moderations of an identity it may send. */
    val userActions: List<ContractUserModerationAction>,
    /** What it may do on each document type, only the types on which it may do something. */
    val documentTypes: List<ContractDocumentTypeModerationOffer>,
    /** Whether it may approve team actions other members proposed. */
    val approveTeamActions: Boolean,
) {
    /** What it may do on [documentTypeName], null when nothing. */
    fun documentType(documentTypeName: String): ContractDocumentTypeModerationOffer? =
        documentTypes.firstOrNull { it.documentTypeName == documentTypeName }
}

/**
 * Which identities of one wallet may moderate a contract and what each may do, as Rust read
 * the contract and, for an elected contract, its seated team. It names who may sign what.
 * Whether a given target, document or team action admits the moderation is Platform's check
 * when it is sent, refused with its consensus code.
 */
data class ContractModerationOffer(
    /** The contract asked about. */
    val contractId: String,
    /** Who moderates the contract. */
    val moderatorsTeam: ContractModeratorsPotTeam,
    /** The wallet's identities that moderate it, in identity id order. */
    val identities: List<ContractIdentityModerationOffer>,
)

/**
 * Why a moderator acts: free text and, for a seated team, a `reason` document of the
 * moderation charters contract its proposal lists. Port of Swift's
 * `ContractModerationReasonInput`.
 */
class ContractModerationReasonInput(
    val text: String = "",
    /** The reason document's 32-byte id, or null. */
    val reasonDocumentId: ByteArray? = null,
) {
    override fun equals(other: Any?): Boolean =
        other is ContractModerationReasonInput &&
            text == other.text &&
            (reasonDocumentId?.contentEquals(other.reasonDocumentId) ?: (other.reasonDocumentId == null))

    override fun hashCode(): Int = text.hashCode() * 31 + (reasonDocumentId?.contentHashCode() ?: 0)

    override fun toString(): String =
        "ContractModerationReasonInput(text=$text, reasonDocument=${reasonDocumentId != null})"
}

/**
 * A target's status after a moderation, as its proof shows it. A ban proves every barring list
 * the contract keeps; the other moderations prove the one list they edit, so [status] says
 * nothing of the others.
 */
data class ModeratedContractUser(
    val contractId: String,
    val identityId: String,
    /** In the shape the status read answers with. */
    val status: ContractModerationStatus,
)

/** What a moderator's deletion left. */
data class ContractDocumentDeletion(
    val contractId: String,
    val documentTypeName: String,
    val documentId: String,
    /** The removal record, as the removals read writes one; null on a type whose deletions keep no record. */
    val removal: ContractDocumentRemovalEntry?,
    /**
     * The document as it was just before the deletion, serialized under its type, base64: what
     * a restore takes back. The wallet always writes it (a document it cannot read is refused
     * before the deletion is sent); nullable so JSON without it still decodes.
     */
    val documentBytes: String?,
) {
    /** [documentBytes] decoded, null when absent or not base64. */
    val documentData: ByteArray?
        get() = documentBytes?.let {
            try {
                Base64.getDecoder().decode(it)
            } catch (e: IllegalArgumentException) {
                null
            }
        }
}

/** The removal record a restore marked. */
data class ContractDocumentRestore(
    val contractId: String,
    val documentTypeName: String,
    val documentId: String,
    /** The record, now marked restored. */
    val removal: ContractDocumentRemovalEntry,
)

/** A team action after a proposal or an approval, as the proof shows it. */
data class ContractTeamActionSignature(
    val contractId: String,
    /** The action's id: what the other members approve it by. */
    val actionId: String,
    /** Active while the approvals fall short of the rule, closed once the action ran. */
    val status: ContractTeamActionStatus,
)

/** The document a moderator's field change left, as its proof shows it. */
data class ContractDocumentFieldsChange(
    val contractId: String,
    val documentTypeName: String,
    /** The document's id (`$id`). */
    val documentId: String,
    /** Its revision now (`$revision`), null on a type that keeps none. */
    val revision: ULong?,
    /** The document as it now stands, as JSON text with its keys sorted, as the Swift SDK writes it. */
    val documentJson: String,
)
