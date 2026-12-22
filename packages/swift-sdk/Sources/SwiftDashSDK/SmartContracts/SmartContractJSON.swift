import Foundation

/// Writes the JSON the smart contract functions of the FFI read.
enum SmartContractJSON {
    static func encode<T: Encodable>(_ value: T) throws -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return String(decoding: try encoder.encode(value), as: UTF8.self)
    }
}

// MARK: - Integers

/// An integer the JSON of the smart contract types writes as a number, or as
/// a string of digits beyond 2^53 - 1. Written as a number, which Rust reads
/// exactly.
@propertyWrapper
public struct ContractJSONInteger<Value: Sendable & Hashable>: Sendable, Hashable {
    public var wrappedValue: Value

    public init(wrappedValue: Value) {
        self.wrappedValue = wrappedValue
    }
}

/// What ``ContractJSONInteger`` carries: `UInt64`, and `nil` where a field may
/// be null.
public protocol ContractJSONIntegerValue: Sendable, Hashable, Encodable {
    static func read(_ container: SingleValueDecodingContainer) throws -> Self
}

extension UInt64: ContractJSONIntegerValue {
    public static func read(_ container: SingleValueDecodingContainer) throws -> UInt64 {
        if let number = try? container.decode(UInt64.self) { return number }
        guard let number = UInt64(try container.decode(String.self)) else {
            throw DecodingError.dataCorruptedError(
                in: container, debugDescription: "expected an unsigned integer"
            )
        }
        return number
    }
}

extension Optional: ContractJSONIntegerValue where Wrapped == UInt64 {
    public static func read(_ container: SingleValueDecodingContainer) throws -> UInt64? {
        container.decodeNil() ? nil : try UInt64.read(container)
    }
}

extension ContractJSONInteger: Decodable where Value: ContractJSONIntegerValue {
    public init(from decoder: Decoder) throws {
        wrappedValue = try Value.read(try decoder.singleValueContainer())
    }
}

extension ContractJSONInteger: Encodable where Value: ContractJSONIntegerValue {
    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(wrappedValue)
    }
}

// MARK: - Tagged objects

/// A field of the JSON of a smart contract type.
struct ContractJSONKey: CodingKey, ExpressibleByStringLiteral {
    static let type: ContractJSONKey = "$type"

    let stringValue: String
    var intValue: Int? { nil }

    init(stringLiteral value: String) { stringValue = value }
    init(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { nil }
}

/// Reads an object whose `$type` names the variant the rest belongs to.
struct ContractJSONReader {
    let fields: KeyedDecodingContainer<ContractJSONKey>
    let type: String

    init(_ decoder: Decoder) throws {
        fields = try decoder.container(keyedBy: ContractJSONKey.self)
        type = try fields.decode(String.self, forKey: .type)
    }

    func value<T: Decodable>(_ key: ContractJSONKey, as type: T.Type = T.self) throws -> T {
        try fields.decode(type, forKey: key)
    }

    func integer(_ key: ContractJSONKey) throws -> UInt64 {
        try fields.decode(ContractJSONInteger<UInt64>.self, forKey: key).wrappedValue
    }

    var unknown: DecodingError {
        .dataCorruptedError(forKey: .type, in: fields, debugDescription: "unknown variant \(type)")
    }
}

extension Encoder {
    /// Writes `type` as `$type` and returns the object for the other fields.
    fileprivate func contractVariant(
        _ type: String
    ) throws -> KeyedEncodingContainer<ContractJSONKey> {
        var fields = container(keyedBy: ContractJSONKey.self)
        try fields.encode(type, forKey: .type)
        return fields
    }
}

extension ContractAsset: Codable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "credits": self = .credits
        case "token": self = .token(tokenId: try json.value("tokenId"))
        default: throw json.unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .credits:
            _ = try encoder.contractVariant("credits")
        case .token(let tokenId):
            var fields = try encoder.contractVariant("token")
            try fields.encode(tokenId, forKey: "tokenId")
        }
    }
}

extension ContractRight: Encodable {
    public func encode(to encoder: Encoder) throws {
        switch self {
        case .pull(let amount):
            var fields = try encoder.contractVariant("pull")
            try fields.encode(amount, forKey: "amount")
        }
    }
}

extension ContractNetworkAction: Codable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "freeze": self = .freeze
        case "unfreeze": self = .unfreeze
        case "wipe": self = .wipe
        case "recoverTokens": self = .recoverTokens(try json.value("recovery"))
        default: throw json.unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .freeze: _ = try encoder.contractVariant("freeze")
        case .unfreeze: _ = try encoder.contractVariant("unfreeze")
        case .wipe: _ = try encoder.contractVariant("wipe")
        case .recoverTokens(let recovery):
            var fields = try encoder.contractVariant("recoverTokens")
            try fields.encode(recovery, forKey: "recovery")
        }
    }
}

extension SmartContractAction: Encodable {
    public func encode(to encoder: Encoder) throws {
        switch self {
        case .storeCode(let modules):
            var fields = try encoder.contractVariant("storeCode")
            try fields.encode(modules.map { $0.base64EncodedString() }, forKey: "modules")
        case .deploy(let manifest, let modules):
            var fields = try encoder.contractVariant("deploy")
            try fields.encode(manifest, forKey: "manifest")
            try fields.encode(modules.map { $0.base64EncodedString() }, forKey: "modules")
        case .cancelPendingVersion(let version):
            var fields = try encoder.contractVariant("cancelPendingVersion")
            try fields.encode(version, forKey: "version")
        case .setVersionStatus(let version, let status):
            var fields = try encoder.contractVariant("setVersionStatus")
            try fields.encode(version, forKey: "version")
            try fields.encode(status, forKey: "status")
        case .cancelJob(let jobId):
            var fields = try encoder.contractVariant("cancelJob")
            try fields.encode(jobId, forKey: "jobId")
        case .deposit(let bucket, let amounts):
            var fields = try encoder.contractVariant("deposit")
            try fields.encode(bucket, forKey: "bucket")
            try fields.encode(amounts, forKey: "amounts")
        case .proposeNetworkAction(let action):
            var fields = try encoder.contractVariant("proposeNetworkAction")
            try fields.encode(action, forKey: "networkAction")
        }
    }
}

extension ContractInvocation: Decodable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "transaction":
            self = .transaction(
                identityId: try json.value("identityId"), nonce: try json.integer("nonce")
            )
        case "job":
            self = .job(
                jobId: try json.value("jobId"),
                run: try json.integer("run"),
                attempt: try json.value("attempt")
            )
        default: throw json.unknown
        }
    }
}

extension ContractCallOutcome: Decodable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "succeeded": self = .succeeded(try json.value("returned"))
        case "failed": self = .failed(try json.value("failure"))
        default: throw json.unknown
        }
    }
}

extension ContractReturnedValue: Decodable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "bytes": self = .bytes(try json.value("bytes"))
        case "hash":
            self = .hash(length: try json.value("length"), sha256: try json.value("sha256"))
        default: throw json.unknown
        }
    }
}

extension ContractCallFailure: Decodable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "outOfUnits": self = .outOfUnits
        case "outOfFee": self = .outOfFee
        case "stackOverflow": self = .stackOverflow
        case "outOfMemory": self = .outOfMemory
        case "trapped": self = .trapped
        case "request": self = .request(try json.value("refusal"))
        case "rejected":
            self = .rejected(
                contractId: try json.value("contractId"),
                code: try json.value("code"),
                message: try json.value("message")
            )
        case "refused": self = .refused(code: try json.value("code"))
        case "internal": self = .internal
        default: throw json.unknown
        }
    }
}

extension ContractPollSubject: Codable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "versionReady":
            self = .versionReady(
                version: try json.value("version"), manifestHash: try json.value("manifestHash")
            )
        case "networkAction":
            self = .networkAction(
                proposerId: try json.value("proposerId"),
                nonce: try json.integer("nonce"),
                action: try json.value("action")
            )
        default: throw json.unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .versionReady(let version, let manifestHash):
            var fields = try encoder.contractVariant("versionReady")
            try fields.encode(version, forKey: "version")
            try fields.encode(manifestHash, forKey: "manifestHash")
        case .networkAction(let proposerId, let nonce, let action):
            var fields = try encoder.contractVariant("networkAction")
            try fields.encode(proposerId, forKey: "proposerId")
            try fields.encode(nonce, forKey: "nonce")
            try fields.encode(action, forKey: "action")
        }
    }
}

extension ContractPollOutcome: Decodable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "open": self = .open
        case "applied": self = .applied
        case "notApplicable": self = .notApplicable(obstacle: try json.value("obstacle"))
        case "expired": self = .expired
        default: throw json.unknown
        }
    }
}

extension SmartContractActionOutcome: Decodable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONReader(decoder)
        switch json.type {
        case "called":
            self = .called(receiptId: try json.value("receiptId"), receipt: try json.value("receipt"))
        case "codeStored": self = .codeStored(hashes: try json.value("hashes"))
        case "stateChanged": self = .stateChanged(try json.value("state"))
        case "versionChanged":
            self = .versionChanged(version: try json.value("version"), info: try json.value("info"))
        case "jobCancelled":
            self = .jobCancelled(jobId: try json.value("jobId"))
        case "deposited":
            self = .deposited(bucket: try json.value("bucket"), balances: try json.value("balances"))
        case "actionProposed":
            self = .actionProposed(pollId: try json.value("pollId"), poll: try json.value("poll"))
        default: throw json.unknown
        }
    }
}

// MARK: - Names and objects of one member

/// The form serde gives an enum without a tag of its own: the name of the
/// variant, or an object whose one member, named after the variant, holds its
/// content.
struct ContractJSONVariant {
    let name: String
    private let content: KeyedDecodingContainer<ContractJSONKey>?
    private let decoder: Decoder

    init(_ decoder: Decoder) throws {
        self.decoder = decoder
        if let name = try? decoder.singleValueContainer().decode(String.self) {
            self.name = name
            content = nil
            return
        }
        let content = try decoder.container(keyedBy: ContractJSONKey.self)
        guard content.allKeys.count == 1, let key = content.allKeys.first else {
            throw DecodingError.dataCorrupted(.init(
                codingPath: decoder.codingPath, debugDescription: "expected one variant"
            ))
        }
        name = key.stringValue
        self.content = content
    }

    var isNameAlone: Bool { content == nil }

    func value<T: Decodable>(as type: T.Type = T.self) throws -> T {
        guard let content else { throw unknown }
        return try content.decode(type, forKey: ContractJSONKey(stringValue: name))
    }

    var unknown: DecodingError {
        .dataCorrupted(.init(
            codingPath: decoder.codingPath, debugDescription: "unknown variant \(name)"
        ))
    }
}

extension ContractTokenDeposits: Codable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONVariant(decoder)
        switch (json.name, json.isNameAlone) {
        case ("none", true): self = .none
        case ("any", true): self = .any
        case ("listed", false): self = .listed(tokenIds: try json.value())
        default: throw json.unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .none: try "none".encode(to: encoder)
        case .any: try "any".encode(to: encoder)
        case .listed(let tokenIds): try ["listed": tokenIds].encode(to: encoder)
        }
    }
}

extension ContractManifest.ReceiptPolicy: Codable {
    public init(from decoder: Decoder) throws {
        let json = try ContractJSONVariant(decoder)
        switch (json.name, json.isNameAlone) {
        case ("keep", true): self = .keep
        case ("discard", true): self = .discard
        case ("keepFor", false):
            self = .keepFor(
                milliseconds: try json.value(as: ContractJSONInteger<UInt64>.self).wrappedValue
            )
        default: throw json.unknown
        }
    }

    public func encode(to encoder: Encoder) throws {
        switch self {
        case .keep: try "keep".encode(to: encoder)
        case .discard: try "discard".encode(to: encoder)
        case .keepFor(let milliseconds): try ["keepFor": milliseconds].encode(to: encoder)
        }
    }
}

extension ContractJobOnFailure: Decodable {
    private struct Retry: Decodable {
        let attempts: UInt16
        @ContractJSONInteger var intervalMs: UInt64
        let then: AfterRetries
    }

    public init(from decoder: Decoder) throws {
        let json = try ContractJSONVariant(decoder)
        switch (json.name, json.isNameAlone) {
        case ("drop", true): self = .drop
        case ("skip", true): self = .skip
        case ("retry", false):
            let retry = try json.value(as: Retry.self)
            self = .retry(
                attempts: retry.attempts, intervalMs: retry.intervalMs, then: retry.then
            )
        default: throw json.unknown
        }
    }
}
