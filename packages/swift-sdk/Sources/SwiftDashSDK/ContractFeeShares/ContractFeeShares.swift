import Foundation

// MARK: - Contract fee shares (protocol version 16)
//
// A contract may divide its owner fee pot into shares held by identities. The
// types below are the shapes the fee share functions of `rs-sdk-ffi`
// (`dash_sdk_contract_get_fee_share_*`) and of `rs-platform-wallet-ffi`
// (`platform_wallet_contract_fee_share_*`) write: identifiers as base58
// strings, a number of shares and an amount of credits as JSON integers, and
// the two values 128 bits wide (`settledIndex`, `paidOut`) as decimal
// strings. Rust decides every value here; these types only decode them.
//
// The names follow the JavaScript SDK (`ContractFeeShareHolding`,
// `ContractFeeShareHoldersPage`, `ContractFeeShareOpenOffer`,
// `ContractFeeShareOffersPage`) and, for the state a write returns, the Rust
// SDK (`ContractFeeShareTransferState`, `ContractFeeShareOfferState`,
// `ContractFeeSharePurchaseState`).

/// What one identity holds of a contract's fee shares.
public struct ContractFeeShareHolding: Codable, Sendable, Equatable {
    /// How many of the contract's shares the identity holds. A holding with
    /// no shares left stays until its unclaimed credits are claimed.
    public let shares: UInt32
    /// The credits one share had earned when the holding was last settled.
    /// 128 bits wide.
    public let settledIndex: UInt128
    /// The credits the holding had earned when it was last settled and has
    /// not claimed. It is not what the holding is owed now: that also counts
    /// what its shares earned since.
    public let unclaimed: UInt64

    public init(shares: UInt32, settledIndex: UInt128, unclaimed: UInt64) {
        self.shares = shares
        self.settledIndex = settledIndex
        self.unclaimed = unclaimed
    }

    private enum CodingKeys: String, CodingKey {
        case shares, settledIndex, unclaimed
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        shares = try container.decode(UInt32.self, forKey: .shares)
        settledIndex = try container.decodeDecimal128(forKey: .settledIndex)
        unclaimed = try container.decode(UInt64.self, forKey: .unclaimed)
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(shares, forKey: .shares)
        try container.encode(String(settledIndex), forKey: .settledIndex)
        try container.encode(unclaimed, forKey: .unclaimed)
    }
}

/// A standing offer of fee shares for sale: how many, and the credits a buyer
/// pays for one.
public struct ContractFeeShareOffer: Codable, Sendable, Equatable {
    /// How many of the seller's shares are for sale.
    public let shares: UInt32
    /// The credits a buyer pays for one share.
    public let pricePerShare: UInt64

    public init(shares: UInt32, pricePerShare: UInt64) {
        self.shares = shares
        self.pricePerShare = pricePerShare
    }
}

/// One identity's holding of a contract's fee shares, with the credits in the
/// contract's owner fee pot and what the holders were paid out of it
/// (`SDK.contractFeeShareHolding(contractId:identityId:)`).
///
/// It does not say what the holding is owed: that also needs the contract's
/// number of shares, and Rust computes it. For the identities of a wallet,
/// `ManagedPlatformWallet.contractFeeClaimEligibility(contractId:)` gives it
/// (``ContractFeeClaimEligibility/feeShareOwed``).
public struct ContractFeeShareHoldingState: Codable, Sendable, Equatable {
    /// The contract the holding was read for, base58.
    public let contractId: String
    /// The holding; `nil` when the identity holds no fee shares of the
    /// contract.
    public let holding: ContractFeeShareHolding?
    /// The credits in the contract's owner fee pot, on a contract without fee
    /// shares too.
    public let potCredits: UInt64
    /// The credits the holders were ever paid out of the pot, 128 bits wide;
    /// `nil` when the contract declares no fee shares.
    public let paidOut: UInt128?

    public init(
        contractId: String, holding: ContractFeeShareHolding?, potCredits: UInt64, paidOut: UInt128?
    ) {
        self.contractId = contractId
        self.holding = holding
        self.potCredits = potCredits
        self.paidOut = paidOut
    }

    private enum CodingKeys: String, CodingKey {
        case contractId, holding, potCredits, paidOut
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        contractId = try container.decode(String.self, forKey: .contractId)
        holding = try container.decodeIfPresent(ContractFeeShareHolding.self, forKey: .holding)
        potCredits = try container.decode(UInt64.self, forKey: .potCredits)
        paidOut = try container.decodeDecimal128IfPresent(forKey: .paidOut)
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(contractId, forKey: .contractId)
        try container.encodeIfPresent(holding, forKey: .holding)
        try container.encode(potCredits, forKey: .potCredits)
        try container.encodeIfPresent(paidOut.map { String($0) }, forKey: .paidOut)
    }
}

/// One holder of a contract's fee shares: the identity and what it holds.
public struct ContractFeeShareHolder: Codable, Sendable, Equatable, Identifiable {
    /// The identity that holds the shares, base58.
    public let identityId: String
    /// How many shares it holds.
    public let shares: UInt32
    /// The credits one share had earned when the holding was last settled.
    public let settledIndex: UInt128
    /// The credits the holding had earned then and has not claimed.
    public let unclaimed: UInt64

    public var id: String { identityId }

    /// The holding without its identity.
    public var holding: ContractFeeShareHolding {
        ContractFeeShareHolding(shares: shares, settledIndex: settledIndex, unclaimed: unclaimed)
    }

    public init(identityId: String, shares: UInt32, settledIndex: UInt128, unclaimed: UInt64) {
        self.identityId = identityId
        self.shares = shares
        self.settledIndex = settledIndex
        self.unclaimed = unclaimed
    }

    private enum CodingKeys: String, CodingKey {
        case identityId, shares, settledIndex, unclaimed
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        identityId = try container.decode(String.self, forKey: .identityId)
        shares = try container.decode(UInt32.self, forKey: .shares)
        settledIndex = try container.decodeDecimal128(forKey: .settledIndex)
        unclaimed = try container.decode(UInt64.self, forKey: .unclaimed)
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(identityId, forKey: .identityId)
        try container.encode(shares, forKey: .shares)
        try container.encode(String(settledIndex), forKey: .settledIndex)
        try container.encode(unclaimed, forKey: .unclaimed)
    }
}

/// One page of the holders of a contract's fee shares, in identity id order
/// (`SDK.contractFeeShareHolders(contractId:startAfter:limit:)`).
public struct ContractFeeShareHoldersPage: Codable, Sendable, Equatable {
    /// The holders, in the order the node returned them. A holding with no
    /// shares left and credits still to claim is listed too.
    public let holders: [ContractFeeShareHolder]
    /// The cursor of the next page, as Rust gave it; `nil` when this page
    /// holds fewer holders than the limit, which makes it the last. A full
    /// final page carries one, and the page after it is empty.
    public let nextStartAfter: String?
}

/// One identity's open offer of fee shares for sale. A seller has at most one
/// for a contract.
public struct ContractFeeShareOpenOffer: Codable, Sendable, Equatable, Identifiable {
    /// The identity that offers the shares, base58.
    public let sellerId: String
    /// How many of its shares it offers.
    public let shares: UInt32
    /// The credits a buyer pays for one share.
    public let pricePerShare: UInt64

    public var id: String { sellerId }

    public init(sellerId: String, shares: UInt32, pricePerShare: UInt64) {
        self.sellerId = sellerId
        self.shares = shares
        self.pricePerShare = pricePerShare
    }
}

/// One page of the open offers of a contract's fee shares, in seller id
/// order (`SDK.contractFeeShareOffers(contractId:startAfter:limit:)`).
///
/// Seller id order is the only order the offers are stored in. No page is
/// sorted by price, on the node, in Rust or here: the cheapest offer of a
/// contract is found by reading every page.
public struct ContractFeeShareOffersPage: Codable, Sendable, Equatable {
    /// The offers, in the order the node returned them.
    public let offers: [ContractFeeShareOpenOffer]
    /// The cursor of the next page, as Rust gave it; `nil` when this page
    /// holds fewer offers than the limit, which makes it the last.
    public let nextStartAfter: String?
}

// MARK: - The state a write returns

/// The state the proof of a transfer of fee shares shows
/// (`ManagedPlatformWallet.transferFeeShares`): the holdings of both
/// identities and the sender's offer.
///
/// It is the affected state at the proof's block, not evidence that the
/// transfer executed: a later transition changes the same keys again.
public struct ContractFeeShareTransferState: Codable, Sendable, Equatable {
    /// The contract, base58.
    public let contractId: String
    /// The identity that sent the shares, base58.
    public let senderId: String
    /// The sender's holding; `nil` when the proof shows none.
    public let senderHolding: ContractFeeShareHolding?
    /// The sender's offer, which a transfer lowers when it leaves the sender
    /// with fewer free shares than it offers; `nil` when it has none.
    public let senderOffer: ContractFeeShareOffer?
    /// The identity that received the shares, base58.
    public let recipientId: String
    /// The recipient's holding; `nil` when the proof shows none.
    public let recipientHolding: ContractFeeShareHolding?

    /// Decode the JSON `platform_wallet_contract_fee_share_transfer` writes.
    ///
    /// - Throws: `PlatformWalletError.deserialization` when `json` is not
    ///   that shape.
    public static func decode(fromJSON json: String) throws -> ContractFeeShareTransferState {
        try ContractFeeClaimJSON.decode(
            ContractFeeShareTransferState.self, json, what: "fee share transfer state")
    }
}

/// The state the proof of the setting of an offer, or of its withdrawal,
/// shows (`ManagedPlatformWallet.offerFeeShares`, `withdrawFeeShareOffer`):
/// the seller's offer.
///
/// It is the affected state at the proof's block, not evidence that the
/// transition executed.
public struct ContractFeeShareOfferState: Codable, Sendable, Equatable {
    /// The contract, base58.
    public let contractId: String
    /// The identity whose offer it is, base58.
    public let sellerId: String
    /// The seller's offer; `nil` when it has none, as after a withdrawal
    /// that executed.
    public let offer: ContractFeeShareOffer?

    /// Decode the JSON `platform_wallet_contract_fee_share_offer` and
    /// `platform_wallet_contract_fee_share_withdraw_offer` write.
    ///
    /// - Throws: `PlatformWalletError.deserialization` when `json` is not
    ///   that shape.
    public static func decode(fromJSON json: String) throws -> ContractFeeShareOfferState {
        try ContractFeeClaimJSON.decode(
            ContractFeeShareOfferState.self, json, what: "fee share offer state")
    }
}

/// The state the proof of a purchase of fee shares shows
/// (`ManagedPlatformWallet.purchaseFeeShares`): the holdings and the credit
/// balances of the buyer and of the seller, and the seller's offer.
///
/// It is the affected state at the proof's block, not evidence that the
/// purchase executed, and it does not say what was charged: the buyer pays
/// the seller's price, which may be less than the total it agreed to.
public struct ContractFeeSharePurchaseState: Codable, Sendable, Equatable {
    /// The contract, base58.
    public let contractId: String
    /// The identity that bought, base58.
    public let buyerId: String
    /// The buyer's holding; `nil` when the proof shows none.
    public let buyerHolding: ContractFeeShareHolding?
    /// The buyer's credit balance.
    public let buyerBalance: UInt64
    /// The identity whose offer was bought from, base58.
    public let sellerId: String
    /// The seller's holding; `nil` when the proof shows none.
    public let sellerHolding: ContractFeeShareHolding?
    /// The seller's offer, lowered by what was bought; `nil` when nothing of
    /// it is left.
    public let sellerOffer: ContractFeeShareOffer?
    /// The seller's credit balance; `nil` when the proof shows none.
    public let sellerBalance: UInt64?

    /// Decode the JSON `platform_wallet_contract_fee_share_purchase` writes.
    ///
    /// - Throws: `PlatformWalletError.deserialization` when `json` is not
    ///   that shape.
    public static func decode(fromJSON json: String) throws -> ContractFeeSharePurchaseState {
        try ContractFeeClaimJSON.decode(
            ContractFeeSharePurchaseState.self, json, what: "fee share purchase state")
    }
}

// MARK: - 128 bit values

extension KeyedDecodingContainer {
    /// The 128 bit number Rust wrote under `key` as a decimal string.
    func decodeDecimal128(forKey key: Key) throws -> UInt128 {
        let text = try decode(String.self, forKey: key)
        guard let value = UInt128(text) else {
            throw DecodingError.dataCorruptedError(
                forKey: key, in: self,
                debugDescription: "\(text) is not a decimal number of at most 128 bits")
        }
        return value
    }

    /// ``decodeDecimal128(forKey:)`` for a key that may be absent or null.
    func decodeDecimal128IfPresent(forKey key: Key) throws -> UInt128? {
        guard let text = try decodeIfPresent(String.self, forKey: key) else { return nil }
        guard let value = UInt128(text) else {
            throw DecodingError.dataCorruptedError(
                forKey: key, in: self,
                debugDescription: "\(text) is not a decimal number of at most 128 bits")
        }
        return value
    }
}
