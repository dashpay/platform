import Foundation
import DashSDKFFI

// A token's event history, read through `rs-platform-wallet-ffi`'s
// `tokens/history.rs`. The reads, their order (newest first), which
// (kind, role) pairs exist and the protocol version they need are the Rust
// wallet's; this file sends the arguments and decodes the page as received.

// MARK: - Query arguments

/// A kind of token event the token history contract records. The raw value
/// is the kind's position in the Rust wallet's `TokenHistoryKind::ALL`, which
/// the FFI reads.
public enum TokenHistoryKind: UInt8, CaseIterable, Equatable, Sendable {
    case mint = 0
    case burn = 1
    case transfer = 2
    case claim = 3
    /// A change of the token's direct purchase price.
    case directPricing = 4
    case directPurchase = 5
    case freeze = 6
    case unfreeze = 7
    case destroyFrozenFunds = 8
    /// A pause or a resumption of the token.
    case emergencyAction = 9
    /// A change of one item of the token's configuration.
    case configUpdate = 10
}

extension TokenHistoryKind {
    /// Whether `tokenHistory(tokenId:kind:startAfter:limit:)` reads this kind:
    /// the Rust wallet's answer, not a table kept here.
    public func isIndexedByDate() throws -> Bool {
        var indexed = false
        try platform_wallet_token_history_kind_is_indexed_by_date(rawValue, &indexed).check()
        return indexed
    }

    /// Whether `tokenHistory(tokenId:kind:role:identityId:startAfter:limit:)`
    /// reads this kind by the identity in `role`: the Rust wallet's answer,
    /// not a table kept here.
    public func isIndexed(byIdentityAs role: TokenHistoryRole) throws -> Bool {
        var indexed = false
        try platform_wallet_token_history_kind_is_indexed_by_identity(
            rawValue, role.rawValue, &indexed
        ).check()
        return indexed
    }
}

/// What an identity is to the events `tokenHistory(…role:identityId:…)` reads.
public enum TokenHistoryRole: UInt8, CaseIterable, Equatable, Sendable {
    /// The identity whose state transition caused the event.
    case actor = 0
    /// The identity the event names: the recipient of a mint, a transfer or a
    /// claim, the identity tokens were burned from, the identity frozen,
    /// unfrozen or whose frozen funds were destroyed.
    case subject = 1
}

/// A pause or a resumption of a token. The raw value is the number a history
/// document holds for the action.
public enum TokenHistoryEmergencyAction: UInt8, CaseIterable, Equatable, Sendable {
    case pause = 0
    case resume = 1
}

// MARK: - Page and entry

/// One page of a token's history, newest first.
public struct TokenHistoryPage: Decodable, Equatable, Sendable {
    public let entries: [TokenHistoryEntry]
    /// The `startAfter` of the next page; `nil` when this was the last one.
    public let nextStartAfter: Data?

    public init(entries: [TokenHistoryEntry], nextStartAfter: Data?) {
        self.entries = entries
        self.nextStartAfter = nextStartAfter
    }

    enum CodingKeys: String, CodingKey {
        case entries
        case nextStartAfter
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.entries = try c.decode([TokenHistoryEntry].self, forKey: .entries)
        self.nextStartAfter = try c.decodeTokenHistoryIdentifierIfPresent(forKey: .nextStartAfter)
    }
}

/// One recorded token event.
public struct TokenHistoryEntry: Decodable, Equatable, Sendable {
    /// The history document's id.
    public let documentId: Data
    /// The identity whose state transition caused the event: the minter, the
    /// sender of a transfer, the claimant, the purchaser, the identity that
    /// froze another or changed the configuration.
    public let actorId: Identifier
    /// The time of the block that recorded the event, in milliseconds since
    /// the Unix epoch.
    public let createdAtMs: UInt64
    /// The height of the block that recorded the event.
    public let blockHeight: UInt64
    public let event: TokenHistoryEvent

    public init(
        documentId: Data,
        actorId: Identifier,
        createdAtMs: UInt64,
        blockHeight: UInt64,
        event: TokenHistoryEvent
    ) {
        self.documentId = documentId
        self.actorId = actorId
        self.createdAtMs = createdAtMs
        self.blockHeight = blockHeight
        self.event = event
    }

    enum CodingKeys: String, CodingKey {
        case documentId
        case actorId
        case createdAtMs
        case blockHeight
        case type
        case event
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.documentId = try c.decodeTokenHistoryIdentifier(forKey: .documentId)
        self.actorId = try c.decodeTokenHistoryIdentifier(forKey: .actorId)
        self.createdAtMs = try c.decode(UInt64.self, forKey: .createdAtMs)
        self.blockHeight = try c.decode(UInt64.self, forKey: .blockHeight)
        let type = try c.decode(String.self, forKey: .type)
        guard let event = try TokenHistoryEvent(
            from: c.superDecoder(forKey: .event),
            type: type
        ) else {
            throw DecodingError.dataCorruptedError(
                forKey: .type,
                in: c,
                debugDescription: "unknown token history event type \(type)"
            )
        }
        self.event = event
    }
}

// MARK: - Event payloads

/// The encrypted note of a transfer both parties can read, as stored:
/// nothing here decrypts it.
public struct TokenHistorySharedEncryptedNote: Decodable, Equatable, Sendable {
    public let senderKeyIndex: UInt32
    public let recipientKeyIndex: UInt32
    public let data: Data

    public init(senderKeyIndex: UInt32, recipientKeyIndex: UInt32, data: Data) {
        self.senderKeyIndex = senderKeyIndex
        self.recipientKeyIndex = recipientKeyIndex
        self.data = data
    }

    enum CodingKeys: String, CodingKey {
        case senderKeyIndex
        case recipientKeyIndex
        case data
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.senderKeyIndex = try c.decode(UInt32.self, forKey: .senderKeyIndex)
        self.recipientKeyIndex = try c.decode(UInt32.self, forKey: .recipientKeyIndex)
        self.data = try c.decodeTokenHistoryHex(forKey: .data)
    }
}

/// The encrypted note of a transfer only its sender can read, as stored:
/// nothing here decrypts it.
public struct TokenHistoryPersonalEncryptedNote: Decodable, Equatable, Sendable {
    public let rootEncryptionKeyIndex: UInt32
    public let derivationEncryptionKeyIndex: UInt32
    public let data: Data

    public init(rootEncryptionKeyIndex: UInt32, derivationEncryptionKeyIndex: UInt32, data: Data) {
        self.rootEncryptionKeyIndex = rootEncryptionKeyIndex
        self.derivationEncryptionKeyIndex = derivationEncryptionKeyIndex
        self.data = data
    }

    enum CodingKeys: String, CodingKey {
        case rootEncryptionKeyIndex
        case derivationEncryptionKeyIndex
        case data
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.rootEncryptionKeyIndex = try c.decode(UInt32.self, forKey: .rootEncryptionKeyIndex)
        self.derivationEncryptionKeyIndex = try c.decode(
            UInt32.self, forKey: .derivationEncryptionKeyIndex
        )
        self.data = try c.decodeTokenHistoryHex(forKey: .data)
    }
}

/// The distribution a claim was paid from.
public enum TokenHistoryClaimDistribution: String, Decodable, Equatable, Sendable {
    case preProgrammed
    case perpetual
    case oncePerIdentity
}

/// What the recipient of a claim is to the distribution.
public enum TokenHistoryClaimRecipientKind: String, Decodable, Equatable, Sendable {
    case identity
    case contractOwner
    case evonode
}

/// A direct purchase price a token was given (`TokenPricingSchedule` in
/// rs-dpp).
public enum TokenHistoryPriceSchedule: Equatable, Sendable {
    /// One price in credits per token, whatever the amount.
    case singlePrice(UInt64)
    /// Tiers in the order received (ascending minimum amount).
    case setPrices([TokenPriceTier])
}

/// What happened, per kind of event. Amounts are raw token units, costs and
/// prices are credits.
public enum TokenHistoryEvent: Equatable, Sendable {
    case mint(amount: UInt64, recipientId: Identifier, note: String?)
    case burn(amount: UInt64, burnFromId: Identifier, note: String?)
    case transfer(
        amount: UInt64,
        recipientId: Identifier,
        publicNote: String?,
        sharedEncryptedNote: TokenHistorySharedEncryptedNote?,
        personalEncryptedNote: TokenHistoryPersonalEncryptedNote?
    )
    case claim(
        amount: UInt64,
        recipientId: Identifier,
        distribution: TokenHistoryClaimDistribution,
        recipientKind: TokenHistoryClaimRecipientKind,
        note: String?
    )
    /// `priceSchedule` is `nil` when direct purchase was switched off.
    case directPricing(priceSchedule: TokenHistoryPriceSchedule?, note: String?)
    case directPurchase(amount: UInt64, totalCost: UInt64)
    case freeze(frozenIdentityId: Identifier, note: String?)
    case unfreeze(frozenIdentityId: Identifier, note: String?)
    case destroyFrozenFunds(frozenIdentityId: Identifier, amount: UInt64, note: String?)
    case emergencyAction(action: TokenHistoryEmergencyAction, note: String?)
    /// `changeItemType` is the item's number in rs-dpp
    /// (`TokenConfigurationChangeItem::u8_item_index`), `description` is
    /// rs-dpp's text for the change.
    case configUpdate(changeItemType: UInt8, description: String, note: String?)

    /// The kind of event this is.
    public var kind: TokenHistoryKind {
        switch self {
        case .mint: return .mint
        case .burn: return .burn
        case .transfer: return .transfer
        case .claim: return .claim
        case .directPricing: return .directPricing
        case .directPurchase: return .directPurchase
        case .freeze: return .freeze
        case .unfreeze: return .unfreeze
        case .destroyFrozenFunds: return .destroyFrozenFunds
        case .emergencyAction: return .emergencyAction
        case .configUpdate: return .configUpdate
        }
    }

    /// The `event` object of an entry whose `type` is `type`; `nil` for a
    /// type this SDK does not know.
    init?(from decoder: Decoder, type: String) throws {
        let c = try decoder.container(keyedBy: EventKeys.self)
        switch type {
        case "mint":
            self = .mint(
                amount: try c.decodeTokenHistoryAmount(forKey: .amount),
                recipientId: try c.decodeTokenHistoryIdentifier(forKey: .recipientId),
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        case "burn":
            self = .burn(
                amount: try c.decodeTokenHistoryAmount(forKey: .amount),
                burnFromId: try c.decodeTokenHistoryIdentifier(forKey: .burnFromId),
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        case "transfer":
            self = .transfer(
                amount: try c.decodeTokenHistoryAmount(forKey: .amount),
                recipientId: try c.decodeTokenHistoryIdentifier(forKey: .recipientId),
                publicNote: try c.decodeIfPresent(String.self, forKey: .publicNote),
                sharedEncryptedNote: try c.decodeIfPresent(
                    TokenHistorySharedEncryptedNote.self, forKey: .sharedEncryptedNote
                ),
                personalEncryptedNote: try c.decodeIfPresent(
                    TokenHistoryPersonalEncryptedNote.self, forKey: .personalEncryptedNote
                )
            )
        case "claim":
            self = .claim(
                amount: try c.decodeTokenHistoryAmount(forKey: .amount),
                recipientId: try c.decodeTokenHistoryIdentifier(forKey: .recipientId),
                distribution: try c.decode(
                    TokenHistoryClaimDistribution.self, forKey: .distribution
                ),
                recipientKind: try c.decode(
                    TokenHistoryClaimRecipientKind.self, forKey: .recipientKind
                ),
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        case "directPricing":
            self = .directPricing(
                priceSchedule: try c.decodeIfPresent(
                    TokenHistoryPriceSchedule.self, forKey: .priceSchedule
                ),
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        case "directPurchase":
            self = .directPurchase(
                amount: try c.decodeTokenHistoryAmount(forKey: .amount),
                totalCost: try c.decodeTokenHistoryAmount(forKey: .totalCost)
            )
        case "freeze":
            self = .freeze(
                frozenIdentityId: try c.decodeTokenHistoryIdentifier(forKey: .frozenIdentityId),
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        case "unfreeze":
            self = .unfreeze(
                frozenIdentityId: try c.decodeTokenHistoryIdentifier(forKey: .frozenIdentityId),
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        case "destroyFrozenFunds":
            self = .destroyFrozenFunds(
                frozenIdentityId: try c.decodeTokenHistoryIdentifier(forKey: .frozenIdentityId),
                amount: try c.decodeTokenHistoryAmount(forKey: .amount),
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        case "emergencyAction":
            let name = try c.decode(String.self, forKey: .action)
            let action: TokenHistoryEmergencyAction
            switch name {
            case "pause": action = .pause
            case "resume": action = .resume
            default:
                throw DecodingError.dataCorruptedError(
                    forKey: .action,
                    in: c,
                    debugDescription: "unknown token emergency action \(name)"
                )
            }
            self = .emergencyAction(
                action: action,
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        case "configUpdate":
            self = .configUpdate(
                changeItemType: try c.decode(UInt8.self, forKey: .changeItemType),
                description: try c.decode(String.self, forKey: .description),
                note: try c.decodeIfPresent(String.self, forKey: .note)
            )
        default:
            return nil
        }
    }

    fileprivate enum EventKeys: String, CodingKey {
        case amount
        case recipientId
        case burnFromId
        case frozenIdentityId
        case note
        case publicNote
        case sharedEncryptedNote
        case personalEncryptedNote
        case distribution
        case recipientKind
        case priceSchedule
        case totalCost
        case action
        case changeItemType
        case description
    }
}

extension TokenHistoryPriceSchedule: Decodable {
    private enum CodingKeys: String, CodingKey {
        case kind
        case price
        case tiers
    }

    private enum TierKeys: String, CodingKey {
        case amount
        case price
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let kind = try c.decode(String.self, forKey: .kind)
        switch kind {
        case "singlePrice":
            self = .singlePrice(try c.decodeTokenHistoryAmount(forKey: .price))
        case "setPrices":
            var rows = try c.nestedUnkeyedContainer(forKey: .tiers)
            var tiers: [TokenPriceTier] = []
            while !rows.isAtEnd {
                let row = try rows.nestedContainer(keyedBy: TierKeys.self)
                tiers.append(
                    TokenPriceTier(
                        minimumAmount: try row.decodeTokenHistoryAmount(forKey: .amount),
                        pricePerToken: try row.decodeTokenHistoryAmount(forKey: .price)
                    )
                )
            }
            self = .setPrices(tiers)
        default:
            throw DecodingError.dataCorruptedError(
                forKey: .kind,
                in: c,
                debugDescription: "unknown token price schedule kind \(kind)"
            )
        }
    }
}

// MARK: - ManagedPlatformWallet token history reads

extension ManagedPlatformWallet {
    /// One page of the `kind` events of the token `tokenId`, newest first.
    ///
    /// Pass `startAfter: nil` for the first page and the returned
    /// `nextStartAfter` for each one after it, with the same `limit`
    /// (0 is the platform's cap of 100). A token that records nothing reads
    /// as an empty page.
    ///
    /// Throws the wallet's error for a kind the token history contract does
    /// not index by date alone (freeze, unfreeze, destroyFrozenFunds,
    /// emergencyAction, configUpdate), and
    /// `PlatformWalletError.protocolVersionNotActive` on a network below
    /// protocol version 14.
    public func tokenHistory(
        tokenId: Identifier,
        kind: TokenHistoryKind,
        startAfter: Data? = nil,
        limit: UInt32 = 0
    ) async throws -> TokenHistoryPage {
        let handle = self.handle
        let tokenBytes = try ManagedPlatformWallet.tokenHistoryIdentifierBytes(tokenId, name: "tokenId")
        let startBytes = try ManagedPlatformWallet.tokenHistoryOptionalIdentifierBytes(startAfter, name: "startAfter")
        let kindRaw = kind.rawValue

        return try await Task.detached(priority: .userInitiated) {
            var jsonOut: UnsafeMutablePointer<CChar>? = nil
            try tokenBytes.withUnsafeBufferPointer { tokenBp in
                try ManagedPlatformWallet.tokenHistoryWithOptionalBytes(startBytes) { startPtr in
                    try platform_wallet_token_history_by_date(
                        handle,
                        tokenBp.baseAddress!,
                        kindRaw,
                        startPtr,
                        limit,
                        &jsonOut
                    ).check()
                }
            }
            return try ManagedPlatformWallet.consumeTokenHistoryPage(jsonOut)
        }.value
    }

    /// One page of the `kind` events of the token `tokenId` that the identity
    /// `identityId` caused (`.actor`) or that name it (`.subject`), newest
    /// first. Pages as `tokenHistory(tokenId:kind:startAfter:limit:)` does.
    ///
    /// Throws the wallet's error for a (kind, role) pair the token history
    /// contract has no index for.
    public func tokenHistory(
        tokenId: Identifier,
        kind: TokenHistoryKind,
        role: TokenHistoryRole,
        identityId: Identifier,
        startAfter: Data? = nil,
        limit: UInt32 = 0
    ) async throws -> TokenHistoryPage {
        let handle = self.handle
        let tokenBytes = try ManagedPlatformWallet.tokenHistoryIdentifierBytes(tokenId, name: "tokenId")
        let identityBytes = try ManagedPlatformWallet.tokenHistoryIdentifierBytes(identityId, name: "identityId")
        let startBytes = try ManagedPlatformWallet.tokenHistoryOptionalIdentifierBytes(startAfter, name: "startAfter")
        let kindRaw = kind.rawValue
        let roleRaw = role.rawValue

        return try await Task.detached(priority: .userInitiated) {
            var jsonOut: UnsafeMutablePointer<CChar>? = nil
            try tokenBytes.withUnsafeBufferPointer { tokenBp in
                try identityBytes.withUnsafeBufferPointer { identityBp in
                    try ManagedPlatformWallet.tokenHistoryWithOptionalBytes(startBytes) { startPtr in
                        try platform_wallet_token_history_by_identity(
                            handle,
                            tokenBp.baseAddress!,
                            kindRaw,
                            roleRaw,
                            identityBp.baseAddress!,
                            startPtr,
                            limit,
                            &jsonOut
                        ).check()
                    }
                }
            }
            return try ManagedPlatformWallet.consumeTokenHistoryPage(jsonOut)
        }.value
    }

    /// One page of the pauses or of the resumptions of the token `tokenId`,
    /// newest first. Pages as `tokenHistory(tokenId:kind:startAfter:limit:)`
    /// does.
    public func tokenEmergencyActionHistory(
        tokenId: Identifier,
        action: TokenHistoryEmergencyAction,
        startAfter: Data? = nil,
        limit: UInt32 = 0
    ) async throws -> TokenHistoryPage {
        let handle = self.handle
        let tokenBytes = try ManagedPlatformWallet.tokenHistoryIdentifierBytes(tokenId, name: "tokenId")
        let startBytes = try ManagedPlatformWallet.tokenHistoryOptionalIdentifierBytes(startAfter, name: "startAfter")
        let actionRaw = action.rawValue

        return try await Task.detached(priority: .userInitiated) {
            var jsonOut: UnsafeMutablePointer<CChar>? = nil
            try tokenBytes.withUnsafeBufferPointer { tokenBp in
                try ManagedPlatformWallet.tokenHistoryWithOptionalBytes(startBytes) { startPtr in
                    try platform_wallet_token_emergency_action_history(
                        handle,
                        tokenBp.baseAddress!,
                        actionRaw,
                        startPtr,
                        limit,
                        &jsonOut
                    ).check()
                }
            }
            return try ManagedPlatformWallet.consumeTokenHistoryPage(jsonOut)
        }.value
    }

    /// One page of the updates of one configuration item of the token
    /// `tokenId`, newest first. `changeItemType` is the item's number in
    /// rs-dpp (`TokenConfigurationChangeItem::u8_item_index`), the one a
    /// `TokenHistoryEvent.configUpdate` carries; a number no update has reads
    /// as an empty page. Pages as
    /// `tokenHistory(tokenId:kind:startAfter:limit:)` does.
    ///
    /// This number is not the `ffiTag` a configuration update is sent with:
    /// the two numberings differ (max supply is 4 here), so pass a number
    /// read from a history entry or from rs-dpp, never a write tag.
    public func tokenConfigUpdateHistory(
        tokenId: Identifier,
        changeItemType: UInt8,
        startAfter: Data? = nil,
        limit: UInt32 = 0
    ) async throws -> TokenHistoryPage {
        let handle = self.handle
        let tokenBytes = try ManagedPlatformWallet.tokenHistoryIdentifierBytes(tokenId, name: "tokenId")
        let startBytes = try ManagedPlatformWallet.tokenHistoryOptionalIdentifierBytes(startAfter, name: "startAfter")

        return try await Task.detached(priority: .userInitiated) {
            var jsonOut: UnsafeMutablePointer<CChar>? = nil
            try tokenBytes.withUnsafeBufferPointer { tokenBp in
                try ManagedPlatformWallet.tokenHistoryWithOptionalBytes(startBytes) { startPtr in
                    try platform_wallet_token_config_update_history(
                        handle,
                        tokenBp.baseAddress!,
                        changeItemType,
                        startPtr,
                        limit,
                        &jsonOut
                    ).check()
                }
            }
            return try ManagedPlatformWallet.consumeTokenHistoryPage(jsonOut)
        }.value
    }

    // MARK: Helpers

    /// The page a history read's JSON document holds.
    static func decodeTokenHistoryPage(_ json: Data) throws -> TokenHistoryPage {
        do {
            return try JSONDecoder().decode(TokenHistoryPage.self, from: json)
        } catch {
            throw PlatformWalletError.deserialization(
                "Failed to decode token history JSON: \(error)"
            )
        }
    }

    /// Decode the JSON document the FFI allocated and free it.
    fileprivate static func consumeTokenHistoryPage(
        _ ptr: UnsafeMutablePointer<CChar>?
    ) throws -> TokenHistoryPage {
        guard let ptr else {
            throw PlatformWalletError.serialization(
                "platform-wallet returned a NULL JSON pointer"
            )
        }
        defer { platform_wallet_free_string(ptr) }
        return try decodeTokenHistoryPage(Data(String(cString: ptr).utf8))
    }

    /// The 32 bytes the FFI reads behind an identifier pointer. A value of
    /// another length is refused here because the FFI reads exactly 32 bytes
    /// whatever it is given.
    fileprivate static func tokenHistoryIdentifierBytes(
        _ value: Data,
        name: String
    ) throws -> [UInt8] {
        guard value.count == 32 else {
            throw PlatformWalletError.serialization(
                "\(name) must be 32 bytes, got \(value.count)"
            )
        }
        return Array(value)
    }

    fileprivate static func tokenHistoryOptionalIdentifierBytes(
        _ value: Data?,
        name: String
    ) throws -> [UInt8]? {
        try value.map { try tokenHistoryIdentifierBytes($0, name: name) }
    }

    /// Run `body` with a pointer to `value`, or NULL when there is none.
    fileprivate static func tokenHistoryWithOptionalBytes<R>(
        _ value: [UInt8]?,
        _ body: (UnsafePointer<UInt8>?) throws -> R
    ) rethrows -> R {
        guard let value else {
            return try body(nil)
        }
        return try value.withUnsafeBufferPointer { bp in
            try body(bp.baseAddress)
        }
    }
}

// MARK: - Decoding helpers

private extension KeyedDecodingContainer {
    /// A token amount or a number of credits, sent as a JSON string.
    func decodeTokenHistoryAmount(forKey key: Key) throws -> UInt64 {
        let raw = try decode(String.self, forKey: key)
        guard let value = UInt64(raw) else {
            throw DecodingError.dataCorruptedError(
                forKey: key,
                in: self,
                debugDescription: "expected a UInt64 in a string, got \(raw)"
            )
        }
        return value
    }

    func decodeTokenHistoryIdentifier(forKey key: Key) throws -> Data {
        let raw = try decode(String.self, forKey: key)
        guard let id = Data.identifier(fromBase58: raw), id.count == 32 else {
            throw DecodingError.dataCorruptedError(
                forKey: key,
                in: self,
                debugDescription: "expected a base58 32-byte identifier, got \(raw)"
            )
        }
        return id
    }

    func decodeTokenHistoryIdentifierIfPresent(forKey key: Key) throws -> Data? {
        guard try decodeIfPresent(String.self, forKey: key) != nil else {
            return nil
        }
        return try decodeTokenHistoryIdentifier(forKey: key)
    }

    func decodeTokenHistoryHex(forKey key: Key) throws -> Data {
        let raw = try decode(String.self, forKey: key)
        guard let data = Data(hexString: raw) else {
            throw DecodingError.dataCorruptedError(
                forKey: key,
                in: self,
                debugDescription: "expected hex, got \(raw)"
            )
        }
        return data
    }
}
