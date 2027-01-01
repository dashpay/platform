import Foundation

/// One item of an atomic batch: a document or token action, described with
/// the inputs its single-item call takes.
///
/// A batch is one list of items in wire order, signed once and executed all
/// or nothing (`BatchBuilder`, `SDK.executeBatch`,
/// `ManagedPlatformWallet.executeBatch`). The contract nonce is never an
/// input: Rust reserves the nonces of a batch as one range. Rust and Platform
/// judge every input; nothing here checks one.
///
/// A document item whose type charges a fee for the action carries the
/// signer's `actionFeeAgreement`, as the single write does
/// (``DocumentActionFeeAgreement``).
public enum BatchItem: Sendable, Equatable {
    /// Create a document of `documentType` with `properties`. `entropy` (32
    /// bytes) fixes the document id; Rust draws it at random when it is `nil`.
    /// `contestFund` is the most a contested document pays into the contest it
    /// joins.
    case documentCreate(
        contractId: Identifier,
        documentType: String,
        properties: [String: BatchJSONValue],
        entropy: Data? = nil,
        payment: TokenPaymentInfo? = nil,
        contestFund: UInt64? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    )
    /// Replace every property of the document `documentId`.
    case documentReplace(
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        properties: [String: BatchJSONValue],
        payment: TokenPaymentInfo? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    )
    case documentDelete(
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        payment: TokenPaymentInfo? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    )
    case documentTransfer(
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        recipientId: Identifier,
        payment: TokenPaymentInfo? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    )
    /// Put the document `documentId` on sale for `price` credits.
    case documentUpdatePrice(
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        price: UInt64,
        payment: TokenPaymentInfo? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    )
    /// Buy the document `documentId` for `price` credits.
    case documentPurchase(
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        price: UInt64,
        payment: TokenPaymentInfo? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    )
    case tokenMint(
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        recipientId: Identifier? = nil,
        publicNote: String? = nil,
        group: GroupActionInfo? = nil
    )
    case tokenBurn(
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        publicNote: String? = nil,
        group: GroupActionInfo? = nil
    )
    case tokenTransfer(
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        recipientId: Identifier,
        publicNote: String? = nil
    )
    case tokenFreeze(
        contractId: Identifier,
        tokenPosition: UInt16,
        identityId: Identifier,
        publicNote: String? = nil,
        group: GroupActionInfo? = nil
    )
    case tokenUnfreeze(
        contractId: Identifier,
        tokenPosition: UInt16,
        identityId: Identifier,
        publicNote: String? = nil,
        group: GroupActionInfo? = nil
    )
    case tokenDestroyFrozenFunds(
        contractId: Identifier,
        tokenPosition: UInt16,
        identityId: Identifier,
        publicNote: String? = nil,
        group: GroupActionInfo? = nil
    )
    case tokenClaim(
        contractId: Identifier,
        tokenPosition: UInt16,
        distribution: TokenDistributionType,
        publicNote: String? = nil
    )
    case tokenEmergencyAction(
        contractId: Identifier,
        tokenPosition: UInt16,
        action: EmergencyAction,
        publicNote: String? = nil,
        group: GroupActionInfo? = nil
    )
    /// Set the token's direct purchase price; `nil` stops direct purchases.
    case tokenSetPrice(
        contractId: Identifier,
        tokenPosition: UInt16,
        pricing: TokenPricing?,
        publicNote: String? = nil,
        group: GroupActionInfo? = nil
    )
    /// Buy `amount` tokens for at most `totalAgreedPrice` credits.
    case tokenDirectPurchase(
        contractId: Identifier,
        tokenPosition: UInt16,
        amount: UInt64,
        totalAgreedPrice: UInt64
    )

    /// Who pays a document item's gas fees.
    public enum GasFeesPaidBy: Sendable, Equatable {
        case documentOwner
        case contractOwner
        case preferContractOwner
    }

    /// The token payment a document item agrees to.
    public struct TokenPaymentInfo: Sendable, Equatable {
        /// The contract of the paying token; `nil` for the document's own
        /// contract.
        public var paymentTokenContractId: Identifier?
        public var tokenContractPosition: UInt16
        public var minimumTokenCost: UInt64?
        public var maximumTokenCost: UInt64?
        public var gasFeesPaidBy: GasFeesPaidBy

        public init(
            tokenContractPosition: UInt16,
            paymentTokenContractId: Identifier? = nil,
            minimumTokenCost: UInt64? = nil,
            maximumTokenCost: UInt64? = nil,
            gasFeesPaidBy: GasFeesPaidBy = .documentOwner
        ) {
            self.paymentTokenContractId = paymentTokenContractId
            self.tokenContractPosition = tokenContractPosition
            self.minimumTokenCost = minimumTokenCost
            self.maximumTokenCost = maximumTokenCost
            self.gasFeesPaidBy = gasFeesPaidBy
        }
    }

    /// A group action a token item takes part in.
    public enum GroupActionInfo: Sendable, Equatable {
        /// Propose a new action of the group at `position`; Rust computes the
        /// action's id.
        case propose(position: UInt16)
        /// Confirm the action `actionId` of the group at `position`.
        case confirm(position: UInt16, actionId: Identifier)
    }

    /// A token's direct purchase price: one price per token for every amount,
    /// or a price per token for each tier.
    public enum TokenPricing: Sendable, Equatable {
        case singlePrice(UInt64)
        case setPrices([TokenPriceTier])
    }

    /// What a token emergency action does.
    public enum EmergencyAction: Sendable, Equatable {
        case pause
        case resume
    }
}

// MARK: - Wire form

extension BatchItem: Encodable {
    /// The field names of the native call's item list.
    private enum Field: String, CodingKey {
        case kind
        case contractId = "contract_id"
        case documentType = "document_type"
        case documentId = "document_id"
        case properties
        case entropy
        case payment
        case contestFund = "contest_fund"
        case actionFeeAgreement = "action_fee_agreement"
        case recipientId = "recipient_id"
        case price
        case tokenPosition = "token_position"
        case amount
        case publicNote = "public_note"
        case group
        case identityId = "identity_id"
        case distribution
        case action
        case pricing
        case totalAgreedPrice = "total_agreed_price"
    }

    /// The `kind` that names this item on the wire.
    var wireKind: String {
        switch self {
        case .documentCreate: return "document_create"
        case .documentReplace: return "document_replace"
        case .documentDelete: return "document_delete"
        case .documentTransfer: return "document_transfer"
        case .documentUpdatePrice: return "document_update_price"
        case .documentPurchase: return "document_purchase"
        case .tokenMint: return "token_mint"
        case .tokenBurn: return "token_burn"
        case .tokenTransfer: return "token_transfer"
        case .tokenFreeze: return "token_freeze"
        case .tokenUnfreeze: return "token_unfreeze"
        case .tokenDestroyFrozenFunds: return "token_destroy_frozen_funds"
        case .tokenClaim: return "token_claim"
        case .tokenEmergencyAction: return "token_emergency_action"
        case .tokenSetPrice: return "token_set_price"
        case .tokenDirectPurchase: return "token_direct_purchase"
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Field.self)
        try c.encode(wireKind, forKey: .kind)
        switch self {
        case let .documentCreate(contractId, documentType, properties, entropy, payment, contestFund, actionFeeAgreement):
            try c.encode(contractId.toBase58(), forKey: .contractId)
            try c.encode(documentType, forKey: .documentType)
            try c.encode(properties, forKey: .properties)
            try c.encodeIfPresent(entropy?.toHexString(), forKey: .entropy)
            try c.encodeIfPresent(payment, forKey: .payment)
            try c.encodeIfPresent(contestFund, forKey: .contestFund)
            try c.encodeIfPresent(actionFeeAgreement, forKey: .actionFeeAgreement)
        case let .documentReplace(contractId, documentType, documentId, properties, payment, actionFeeAgreement):
            try encodeDocument(&c, contractId, documentType, documentId, payment, actionFeeAgreement)
            try c.encode(properties, forKey: .properties)
        case let .documentDelete(contractId, documentType, documentId, payment, actionFeeAgreement):
            try encodeDocument(&c, contractId, documentType, documentId, payment, actionFeeAgreement)
        case let .documentTransfer(contractId, documentType, documentId, recipientId, payment, actionFeeAgreement):
            try encodeDocument(&c, contractId, documentType, documentId, payment, actionFeeAgreement)
            try c.encode(recipientId.toBase58(), forKey: .recipientId)
        case let .documentUpdatePrice(contractId, documentType, documentId, price, payment, actionFeeAgreement),
             let .documentPurchase(contractId, documentType, documentId, price, payment, actionFeeAgreement):
            try encodeDocument(&c, contractId, documentType, documentId, payment, actionFeeAgreement)
            try c.encode(price, forKey: .price)
        case let .tokenMint(contractId, tokenPosition, amount, recipientId, publicNote, group):
            try encodeToken(&c, contractId, tokenPosition, publicNote, group)
            try c.encode(amount, forKey: .amount)
            try c.encodeIfPresent(recipientId?.toBase58(), forKey: .recipientId)
        case let .tokenBurn(contractId, tokenPosition, amount, publicNote, group):
            try encodeToken(&c, contractId, tokenPosition, publicNote, group)
            try c.encode(amount, forKey: .amount)
        case let .tokenTransfer(contractId, tokenPosition, amount, recipientId, publicNote):
            try encodeToken(&c, contractId, tokenPosition, publicNote, nil)
            try c.encode(amount, forKey: .amount)
            try c.encode(recipientId.toBase58(), forKey: .recipientId)
        case let .tokenFreeze(contractId, tokenPosition, identityId, publicNote, group),
             let .tokenUnfreeze(contractId, tokenPosition, identityId, publicNote, group),
             let .tokenDestroyFrozenFunds(contractId, tokenPosition, identityId, publicNote, group):
            try encodeToken(&c, contractId, tokenPosition, publicNote, group)
            try c.encode(identityId.toBase58(), forKey: .identityId)
        case let .tokenClaim(contractId, tokenPosition, distribution, publicNote):
            try encodeToken(&c, contractId, tokenPosition, publicNote, nil)
            try c.encode(distribution.batchWireName, forKey: .distribution)
        case let .tokenEmergencyAction(contractId, tokenPosition, action, publicNote, group):
            try encodeToken(&c, contractId, tokenPosition, publicNote, group)
            try c.encode(action.wireName, forKey: .action)
        case let .tokenSetPrice(contractId, tokenPosition, pricing, publicNote, group):
            try encodeToken(&c, contractId, tokenPosition, publicNote, group)
            try c.encodeIfPresent(pricing, forKey: .pricing)
        case let .tokenDirectPurchase(contractId, tokenPosition, amount, totalAgreedPrice):
            try encodeToken(&c, contractId, tokenPosition, nil, nil)
            try c.encode(amount, forKey: .amount)
            try c.encode(totalAgreedPrice, forKey: .totalAgreedPrice)
        }
    }

    private func encodeDocument(
        _ c: inout KeyedEncodingContainer<Field>,
        _ contractId: Identifier,
        _ documentType: String,
        _ documentId: Identifier,
        _ payment: TokenPaymentInfo?,
        _ actionFeeAgreement: DocumentActionFeeAgreement?
    ) throws {
        try c.encode(contractId.toBase58(), forKey: .contractId)
        try c.encode(documentType, forKey: .documentType)
        try c.encode(documentId.toBase58(), forKey: .documentId)
        try c.encodeIfPresent(payment, forKey: .payment)
        try c.encodeIfPresent(actionFeeAgreement, forKey: .actionFeeAgreement)
    }

    private func encodeToken(
        _ c: inout KeyedEncodingContainer<Field>,
        _ contractId: Identifier,
        _ tokenPosition: UInt16,
        _ publicNote: String?,
        _ group: GroupActionInfo?
    ) throws {
        try c.encode(contractId.toBase58(), forKey: .contractId)
        try c.encode(tokenPosition, forKey: .tokenPosition)
        try c.encodeIfPresent(publicNote, forKey: .publicNote)
        try c.encodeIfPresent(group, forKey: .group)
    }

    /// The native call's item list: one JSON array holding every item, in
    /// the order given.
    static func wireJSON(_ items: [BatchItem]) throws -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return String(decoding: try encoder.encode(items), as: UTF8.self)
    }
}

extension BatchItem.TokenPaymentInfo: Encodable {
    private enum Field: String, CodingKey {
        case paymentTokenContractId = "payment_token_contract_id"
        case tokenContractPosition = "token_contract_position"
        case minimumTokenCost = "minimum_token_cost"
        case maximumTokenCost = "maximum_token_cost"
        case gasFeesPaidBy = "gas_fees_paid_by"
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Field.self)
        try c.encodeIfPresent(paymentTokenContractId?.toBase58(), forKey: .paymentTokenContractId)
        try c.encode(tokenContractPosition, forKey: .tokenContractPosition)
        try c.encodeIfPresent(minimumTokenCost, forKey: .minimumTokenCost)
        try c.encodeIfPresent(maximumTokenCost, forKey: .maximumTokenCost)
        let payer: String
        switch gasFeesPaidBy {
        case .documentOwner: payer = "document_owner"
        case .contractOwner: payer = "contract_owner"
        case .preferContractOwner: payer = "prefer_contract_owner"
        }
        try c.encode(payer, forKey: .gasFeesPaidBy)
    }
}

extension BatchItem.GroupActionInfo: Encodable {
    private enum Field: String, CodingKey {
        case position, proposer
        case actionId = "action_id"
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Field.self)
        switch self {
        case .propose(let position):
            try c.encode(position, forKey: .position)
            try c.encode(true, forKey: .proposer)
        case let .confirm(position, actionId):
            try c.encode(position, forKey: .position)
            try c.encode(false, forKey: .proposer)
            try c.encode(actionId.toBase58(), forKey: .actionId)
        }
    }
}

extension BatchItem.TokenPricing: Encodable {
    private enum Field: String, CodingKey {
        case type, price, prices
    }

    private struct Tier: Encodable {
        let amount: UInt64
        let price: UInt64
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Field.self)
        switch self {
        case .singlePrice(let price):
            try c.encode("single_price", forKey: .type)
            try c.encode(price, forKey: .price)
        case .setPrices(let tiers):
            try c.encode("set_prices", forKey: .type)
            try c.encode(
                tiers.map { Tier(amount: $0.minimumAmount, price: $0.pricePerToken) },
                forKey: .prices
            )
        }
    }
}

extension BatchItem.EmergencyAction {
    var wireName: String {
        switch self {
        case .pause: return "pause"
        case .resume: return "resume"
        }
    }
}

extension TokenDistributionType {
    /// The name the batch item list gives this distribution.
    var batchWireName: String {
        switch self {
        case .preProgrammed: return "pre_programmed"
        case .perpetual: return "perpetual"
        case .oncePerIdentity: return "once_per_identity"
        }
    }
}

// MARK: - Builder

/// Collects the items of one atomic batch, in the order they are added.
///
/// The builder only collects: it hands its whole list to one native call
/// (`SDK.executeBatch`, `ManagedPlatformWallet.executeBatch`), which signs
/// it once and executes it all or nothing. Nothing here splits the list,
/// counts it or sends an item alone.
///
/// ```swift
/// let items = BatchBuilder()
///     .adding(.tokenTransfer(contractId: c, tokenPosition: 0, amount: 10, recipientId: bob))
///     .adding(.documentCreate(contractId: d, documentType: "note", properties: ["message": "hi"]))
///     .items
/// ```
public struct BatchBuilder: Sendable, Equatable {
    /// The items collected so far, in wire order.
    public private(set) var items: [BatchItem]

    public init(_ items: [BatchItem] = []) {
        self.items = items
    }

    /// This builder with `item` added after the others.
    public func adding(_ item: BatchItem) -> BatchBuilder {
        var copy = self
        copy.add(item)
        return copy
    }

    /// Adds `item` after the others.
    public mutating func add(_ item: BatchItem) {
        items.append(item)
    }

    /// Removes the item at `index`.
    public mutating func remove(at index: Int) {
        items.remove(at: index)
    }
}
