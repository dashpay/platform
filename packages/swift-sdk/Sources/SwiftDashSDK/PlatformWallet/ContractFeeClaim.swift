import Foundation

// MARK: - Contract fee claims (protocol version 14)
//
// The shapes `platform_wallet_contract_fee_claim` and
// `platform_wallet_contract_fee_claim_eligibility` write
// (`packages/rs-platform-wallet-ffi/src/contract_fee_claim.rs`): identifiers
// as base58 strings, credits and times as JSON integers. Rust decides every
// value here; these types only decode them.
//
// From protocol version 16 a contract may share its owner pot among the
// holders of its fee shares. A claim of such a pot pays the claimant's own
// holding, and its result carries ``ClaimedContractFees/sharedOwnerPot``.

/// One of a contract's two fee pots.
public enum ContractFeePot: String, Codable, Sendable, CaseIterable, Identifiable {
    /// The pot the contract owner claims.
    case owner
    /// The pot the contract's moderation team claims, for the whole team.
    case moderators

    public var id: String { rawValue }

    /// The `pot` byte `platform_wallet_contract_fee_claim` takes: 0 for the
    /// owner pot, 1 for the moderators pot (`CONTRACT_FEE_POT_OWNER` and
    /// `CONTRACT_FEE_POT_MODERATORS` in the FFI). Any other byte is refused
    /// there.
    public var ffiTag: UInt8 {
        switch self {
        case .owner: return 0
        case .moderators: return 1
        }
    }
}

/// Who a contract's moderators pot belonged to when it was read, which
/// decided who may claim it.
public enum ContractModeratorsPotTeam: String, Codable, Sendable {
    /// The contract declares no moderation: nobody claims its moderators pot.
    case noModeration
    /// The team the contract's moderation declaration names.
    case declared
    /// An elected contract with no seated charter: the interim team its
    /// declaration names, which may be nobody.
    case electedInterim
    /// An elected contract with a seated charter: the charter's leader and
    /// its active members.
    case electedSeated
}

/// Which identities of one wallet may claim which fee pot of a contract
/// (`ManagedPlatformWallet.contractFeeClaimEligibility(contractId:)`), as
/// Rust read it from the contract and, for an elected contract, from the
/// moderation charters contract.
///
/// It names who may sign a claim, nothing more: whether the pot holds enough
/// to pay everyone and whether it was already paid out this epoch are
/// Platform's checks at claim time.
public struct ContractFeeClaimEligibility: Codable, Sendable, Equatable {
    /// The contract asked about, base58.
    public let contractId: String
    /// The wallet's identities (base58) that may claim the owner pot: the
    /// contract owner, when this wallet holds it, or, for a contract that
    /// declares fee shares, the identities that hold a holding of them now.
    public let ownerPotClaimants: [String]
    /// What a claim of the owner pot would pay each of its claimants, for a
    /// contract that declares fee shares; empty for any other contract. Rust
    /// computes each amount from the holding, the pot and the contract. It
    /// is what the holding was owed when it was read: a claim is worth
    /// sending when that is more than its fee.
    public let feeShareOwed: [ContractFeeShareOwed]
    /// The wallet's identities (base58) that may claim the moderators pot.
    public let moderatorsPotClaimants: [String]
    /// Who the moderators pot belongs to.
    public let moderatorsPotTeam: ContractModeratorsPotTeam

    public init(
        contractId: String,
        ownerPotClaimants: [String],
        feeShareOwed: [ContractFeeShareOwed],
        moderatorsPotClaimants: [String],
        moderatorsPotTeam: ContractModeratorsPotTeam
    ) {
        self.contractId = contractId
        self.ownerPotClaimants = ownerPotClaimants
        self.feeShareOwed = feeShareOwed
        self.moderatorsPotClaimants = moderatorsPotClaimants
        self.moderatorsPotTeam = moderatorsPotTeam
    }

    /// The identities (base58) that may claim `pot`, as Rust listed them.
    public func claimants(of pot: ContractFeePot) -> [String] {
        switch pot {
        case .owner: return ownerPotClaimants
        case .moderators: return moderatorsPotClaimants
        }
    }

    /// Decode the JSON `platform_wallet_contract_fee_claim_eligibility`
    /// writes.
    ///
    /// - Throws: `PlatformWalletError.deserialization` when `json` is not
    ///   that shape.
    public static func decode(fromJSON json: String) throws -> ContractFeeClaimEligibility {
        try ContractFeeClaimJSON.decode(ContractFeeClaimEligibility.self, json, what: "contract fee claim eligibility")
    }
}

/// What a claim of a shared owner pot would pay one identity, as Rust
/// computed it when the holding was read.
public struct ContractFeeShareOwed: Codable, Sendable, Equatable {
    /// The identity, base58.
    public let identityId: String
    /// The credits its holding is owed.
    public let owed: UInt64

    public init(identityId: String, owed: UInt64) {
        self.identityId = identityId
        self.owed = owed
    }
}

/// What the wait of a claim established about the payout the claim made out
/// of a shared owner pot. Rust decides it from the proof and the receipt.
public enum ContractSharedOwnerPotPayout: String, Codable, Sendable, CaseIterable {
    /// The claim paid the claimant's holding.
    case holding
    /// The claim executed in a block that also records a payout of the whole
    /// pot by the claimant: the contract gained its fee shares in that block,
    /// and the proof does not say whether this claim was that payout or paid
    /// the holding after it. The last claim of
    /// ``ClaimedContractFees/potAfterClaim`` names the claimant and the
    /// block's time.
    case wholePotOrHolding
    /// The proved block holds no receipt of the claim, so nothing is
    /// established about a payout.
    case notEstablished
}

/// The state of a shared owner pot beside the pot and the claimant's balance
/// (``ClaimedContractFees/sharedOwnerPot``).
///
/// It names no amount paid: no proof establishes one for every order of a
/// block's transitions. ``ContractFeeClaimEligibility/feeShareOwed`` gives
/// what a holding is owed before a claim.
public struct ContractSharedOwnerPotClaim: Codable, Sendable, Equatable {
    /// The identity that claimed, base58.
    public let claimantId: String
    /// What the wait established about the payout the claim made.
    public let payout: ContractSharedOwnerPotPayout
    /// The claimant's holding in the proved state; `nil` when it has none:
    /// the claim removed one without shares.
    public let holding: ContractFeeShareHolding?
    /// What the holding is owed again in the proved state: 0 right after a
    /// claim that paid it, unless a fee reached the pot later in the block.
    public let owed: UInt64
    /// What the holders were ever paid out of the pot, 128 bits wide.
    public let paidOut: UInt128

    public init(
        claimantId: String,
        payout: ContractSharedOwnerPotPayout,
        holding: ContractFeeShareHolding?,
        owed: UInt64,
        paidOut: UInt128
    ) {
        self.claimantId = claimantId
        self.payout = payout
        self.holding = holding
        self.owed = owed
        self.paidOut = paidOut
    }

    private enum CodingKeys: String, CodingKey {
        case claimantId, payout, holding, owed, paidOut
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        claimantId = try container.decode(String.self, forKey: .claimantId)
        payout = try container.decode(ContractSharedOwnerPotPayout.self, forKey: .payout)
        holding = try container.decodeIfPresent(ContractFeeShareHolding.self, forKey: .holding)
        owed = try container.decode(UInt64.self, forKey: .owed)
        paidOut = try container.decodeDecimal128(forKey: .paidOut)
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(claimantId, forKey: .claimantId)
        try container.encode(payout, forKey: .payout)
        try container.encodeIfPresent(holding, forKey: .holding)
        try container.encode(owed, forKey: .owed)
        try container.encode(String(paidOut), forKey: .paidOut)
    }
}

/// The balance of one identity after a claim, as the claim's proof shows it.
public struct ContractFeeClaimBalance: Codable, Sendable, Equatable {
    /// The identity, base58.
    public let identityId: String
    /// Its balance after the claim, in credits.
    public let balance: UInt64
}

/// A fee pot claim as its proof shows it
/// (`ManagedPlatformWallet.claimContractFees(claimantIdentityId:contractId:pot:signer:)`).
public struct ClaimedContractFees: Codable, Sendable, Equatable {
    /// The contract whose pot was paid out, base58.
    public let contractId: String
    /// The pot that was paid out.
    public let pot: ContractFeePot
    /// The pot as the claim left it, in the shape of the fee pot read: its
    /// credits are what the split left over plus any fee collected since, and
    /// its last claim is this claim unless the pot was claimed again since.
    public let potAfterClaim: ContractFeePotState
    /// The balance after the claim of every identity the proof shows: every
    /// recipient the contract names, or, for a claim by a member of an
    /// elected contract's seated team or of a shared owner pot, the claimant
    /// alone. In identity id order.
    public let balances: [ContractFeeClaimBalance]
    /// Set for the owner pot of a contract that shares it among the holders
    /// of its fee shares (protocol version 16), `nil` for a pot paid out
    /// whole: the claimant's holding and what the wait established about the
    /// payout. ``potAfterClaim`` is then the owner pot in the proved state,
    /// and its last claim is the last payout of the whole pot, absent when
    /// there was none.
    ///
    /// Which of the two a claim is follows from what the network held when
    /// it took the claim, as Rust read it, not from the contract the caller
    /// holds.
    public let sharedOwnerPot: ContractSharedOwnerPotClaim?

    /// Decode the JSON `platform_wallet_contract_fee_claim` writes.
    ///
    /// - Throws: `PlatformWalletError.deserialization` when `json` is not
    ///   that shape.
    public static func decode(fromJSON json: String) throws -> ClaimedContractFees {
        try ContractFeeClaimJSON.decode(ClaimedContractFees.self, json, what: "contract fee claim")
    }
}

/// Decodes the contract fee claim JSON, for the wrappers and the hermetic
/// decoder tests alike.
enum ContractFeeClaimJSON {
    static func decode<T: Decodable>(_ type: T.Type, _ json: String, what: String) throws -> T {
        do {
            return try JSONDecoder().decode(type, from: Data(json.utf8))
        } catch {
            throw PlatformWalletError.deserialization("Failed to decode the \(what): \(error)")
        }
    }
}
