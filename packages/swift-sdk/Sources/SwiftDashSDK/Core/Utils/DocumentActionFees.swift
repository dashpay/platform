import DashSDKFFI
import Foundation

/// What the signer of a document write agrees to pay in action fees (a
/// document type's `actionFees`, protocol version 14).
///
/// Platform reads the contract when the write executes, not when it was
/// signed, so a write its document type charges for names the fee its signer
/// saw. Without an agreement Platform refuses it (40132), with one that is not
/// what the type declares too (40133), and when the executing epoch's fee
/// multiplier is above what the agreement tolerates (40134). An agreement on a
/// write that is not charged is ignored.
///
/// Take it from `SDK.documentActionFeeQuote(serializedContract:documentType:action:feeMultiplier:)`
/// over the contract the user was shown. The writes never build one from the
/// contract they fetch, so a fee changed since is refused instead of paid.
/// Rust and Platform judge it; nothing here checks one.
///
/// Its `Codable` form is the JSON the native calls use.
public struct DocumentActionFeeAgreement: Sendable, Equatable, Hashable, Codable {
    /// The owner part the document type declares, in credits, before any
    /// multiplier.
    public var owner: UInt64
    /// The moderators part the document type declares, in credits, before any
    /// multiplier.
    public var moderators: UInt64
    /// The terms of a fee priced by the fee multiplier; `nil` agrees to a
    /// fixed fee.
    public var feeMultiplier: AgreedFeeMultiplier?

    public init(owner: UInt64, moderators: UInt64, feeMultiplier: AgreedFeeMultiplier?) {
        self.owner = owner
        self.moderators = moderators
        self.feeMultiplier = feeMultiplier
    }

    private enum CodingKeys: String, CodingKey {
        case owner, moderators
        case feeMultiplier = "fee_multiplier"
    }
}

/// The fee multiplier a signer knew, and how far above it they accept to pay.
public struct AgreedFeeMultiplier: Sendable, Equatable, Hashable, Codable {
    /// The multiplier the fee shown was priced with, in permille: 1000 is 1x.
    public var knownPermille: UInt64
    /// How far above it the multiplier of the epoch the write executes in may
    /// be, in percent of it: 20 accepts up to 1.2 times. A lower multiplier is
    /// always accepted.
    public var increaseTolerancePercent: UInt16

    public init(knownPermille: UInt64, increaseTolerancePercent: UInt16) {
        self.knownPermille = knownPermille
        self.increaseTolerancePercent = increaseTolerancePercent
    }

    private enum CodingKeys: String, CodingKey {
        case knownPermille = "known_permille"
        case increaseTolerancePercent = "increase_tolerance_percent"
    }
}

/// A document write a type may charge an action fee for, by the name Rust
/// reads it under. An erase is never charged.
public enum DocumentFeeAction: String, Sendable, CaseIterable {
    case create
    case replace
    case delete
    case transfer
    case updatePrice = "update_price"
    case purchase
}

/// What a document type charges for an action, and the agreement to pay it.
public struct DocumentActionFeeQuote: Sendable, Equatable {
    /// What a payer pays the contract's owner pot at the known multiplier, in
    /// credits. The contract owner does not pay this part unless the contract
    /// declares fee shares.
    public let chargedOwner: UInt64
    /// What a payer pays the contract's moderators pot at the known
    /// multiplier, in credits.
    public let chargedModerators: UInt64
    /// What to hand the write when the user accepts: the amounts the type
    /// declares, before the multiplier.
    public let agreement: DocumentActionFeeAgreement

    public init(chargedOwner: UInt64, chargedModerators: UInt64, agreement: DocumentActionFeeAgreement) {
        self.chargedOwner = chargedOwner
        self.chargedModerators = chargedModerators
        self.agreement = agreement
    }

    /// The JSON `dash_sdk_document_action_fee_quote` returns.
    private struct Wire: Decodable {
        struct Charged: Decodable {
            let owner: UInt64
            let moderators: UInt64
        }

        let charged: Charged
        let agreement: DocumentActionFeeAgreement
    }

    /// Decode the JSON `dash_sdk_document_action_fee_quote` returns: `nil` for
    /// JSON `null`, when the type charges nothing for the action.
    static func decode(fromJSON json: String) throws -> DocumentActionFeeQuote? {
        if try PropertyConstraintJSON.object(from: json) is NSNull {
            return nil
        }
        guard let wire = try? JSONDecoder().decode(Wire.self, from: Data(json.utf8)) else {
            throw SDKError.serializationError("Malformed action fee quote: \(json)")
        }
        return DocumentActionFeeQuote(
            chargedOwner: wire.charged.owner,
            chargedModerators: wire.charged.moderators,
            agreement: wire.agreement
        )
    }
}

// MARK: - FFI

extension SDK {
    /// What `documentType` charges for `action`, with the agreement to hand
    /// the write, or `nil` when it charges nothing (always so while this SDK's
    /// protocol version is below 14).
    ///
    /// `serializedContract` is the platform serialization of the contract the
    /// user was shown (`PersistentDataContract.binarySerialization`), never of
    /// one fetched behind their back when they sign. `feeMultiplier` names the
    /// multiplier the fee shown is priced with (the current epoch's is the
    /// `fee_multiplier_permille` of `getCurrentEpoch()`) and how much of an
    /// increase the user accepts; a fixed fee ignores it. Rust reads the
    /// contract at this SDK's protocol version and asks the network nothing.
    /// Bridges `dash_sdk_document_action_fee_quote`.
    ///
    /// - Throws: `SDKError.notFound` for a document type the contract does not
    ///   declare, `SDKError.serializationError` for bytes that are not a
    ///   contract.
    public func documentActionFeeQuote(
        serializedContract: Data,
        documentType: String,
        action: DocumentFeeAction,
        feeMultiplier: AgreedFeeMultiplier
    ) throws -> DocumentActionFeeQuote? {
        guard let handle else {
            throw SDKError.invalidState("SDK not initialized")
        }
        let result = serializedContract.withUnsafeBytes { contract in
            documentType.withCString { documentType in
                action.rawValue.withCString { action in
                    dash_sdk_document_action_fee_quote(
                        handle,
                        contract.bindMemory(to: UInt8.self).baseAddress,
                        UInt(contract.count),
                        documentType,
                        action,
                        feeMultiplier.knownPermille,
                        feeMultiplier.increaseTolerancePercent
                    )
                }
            }
        }
        return try DocumentActionFeeQuote.decode(fromJSON: PropertyConstraintJSON.text(of: result))
    }
}

extension Optional where Wrapped == DocumentActionFeeAgreement {
    /// Calls `body` with the agreement as the C struct the native writes take,
    /// or with null when there is none. The pointer is only valid while `body`
    /// runs.
    func withFFIPointer<Result>(
        _ body: (UnsafePointer<DashSDKDocumentActionFeeAgreement>?) throws -> Result
    ) rethrows -> Result {
        guard let agreement = self else {
            return try body(nil)
        }
        let ffi = DashSDKDocumentActionFeeAgreement(
            owner: agreement.owner,
            moderators: agreement.moderators,
            has_fee_multiplier: agreement.feeMultiplier != nil,
            known_fee_multiplier_permille: agreement.feeMultiplier?.knownPermille ?? 0,
            fee_multiplier_increase_tolerance_percent: agreement.feeMultiplier?.increaseTolerancePercent ?? 0
        )
        return try withUnsafePointer(to: ffi) { try body($0) }
    }
}
