import Foundation

// MARK: - Key Type

public enum KeyType: UInt8, CaseIterable, Codable, Sendable {
    case ecdsaSecp256k1 = 0
    case bls12_381 = 1
    case ecdsaHash160 = 2
    case bip13ScriptHash = 3
    case eddsa25519Hash160 = 4
    /// Post-quantum ML-DSA-65 (FIPS 204). The full 1,952-byte public key is
    /// stored; the private key is the 32-byte seed the key pair expands from.
    /// The wallet does not derive this type; `KeychainSigner` signs with a
    /// stored seed through Rust.
    case mlDsa65 = 5
    /// Post-quantum ML-KEM-768 (FIPS 203) encryption key. The full
    /// 1,184-byte encapsulation key is stored; the private key is a 64-byte
    /// seed. It never signs, and the wallet does not derive it.
    case mlKem768 = 6
    /// Post-quantum ML-KEM-1024 (FIPS 203) encryption key. The full
    /// 1,568-byte encapsulation key is stored; the private key is a 64-byte
    /// seed. It never signs, and the wallet does not derive it.
    case mlKem1024 = 7
    /// Post-quantum SLH-DSA-SHA2-128s (FIPS 205, hash-based) signing key.
    /// The full 32-byte public key is stored; the private key is a 32-byte
    /// seed. The wallet does not derive this type; `KeychainSigner` signs
    /// with a stored seed through Rust.
    case slhDsaSha2128s = 8
    /// The hashed form of `mlDsa65`: only the 32-byte SHA-256 of the
    /// 1,952-byte ML-DSA-65 public key is stored, so a signature carries the
    /// public key ahead of the signature itself. The private key is the same
    /// 32-byte seed as `mlDsa65`. The wallet does not derive this type;
    /// `KeychainSigner` signs with a stored seed through Rust.
    case mlDsa65Hash256 = 9
    /// ECDSA on NIST P-384 with SHA-384, an authentication key. The 49-byte
    /// compressed public key is stored; the private key is the 48-byte
    /// scalar, and a signature is 96 bytes (`r || s`). The wallet derives
    /// it in the P-384 tree, and `KeychainSigner` signs with it through
    /// Rust, from the key the wallet derives at its breadcrumb or from a
    /// stored private key. The key that signs an identity's key exchanges
    /// is of this type.
    case ecdsaP384 = 10
    /// Post-quantum composite of ML-DSA-65 and ECDSA P-384 (RFC 10073); a
    /// signature is valid only when both halves verify. The 2,001-byte
    /// public key is stored (the 1,952-byte ML-DSA-65 key, then the 49-byte
    /// compressed P-384 point); the private key is 80 bytes (the 32-byte
    /// ML-DSA-65 seed, then the 48-byte P-384 scalar), and a signature is
    /// 3,405 bytes. Like the other post-quantum signature types,
    /// `KeychainSigner` signs with it through Rust, from the key the wallet
    /// derives at its breadcrumb or from a stored private key.
    case mlDsa65EcdsaP384 = 11
    /// Post-quantum ML-DSA-44 (FIPS 204), the smaller parameter set beside
    /// `mlDsa65`, allowed wherever `mlDsa65` is. The full 1,312-byte public
    /// key is stored; the private key is the 32-byte seed the key pair
    /// expands from, and a signature is 2,420 bytes. `KeychainSigner` signs
    /// with a stored seed through Rust.
    case mlDsa44 = 12
    /// Post-quantum composite encryption key of ML-KEM-768 and ECDH on P-384
    /// (`id-MLKEM768-ECDH-P384-SHA3-256`); the shared secret stays hidden
    /// while either scheme holds. The 1,233-byte public key is stored (the
    /// 1,184-byte ML-KEM-768 encapsulation key, then the 49-byte compressed
    /// P-384 point); the private key is 112 bytes (the 64-byte ML-KEM seed,
    /// then the 48-byte P-384 scalar). Like `mlKem768` it never signs.
    case mlKem768EcdhP384 = 13
    /// The hashed form of `mlDsa65EcdsaP384`: only the 32-byte SHA-256 of the
    /// 2,001-byte composite public key is stored, so a signature carries the
    /// public key ahead of the signature itself, 5,406 bytes. The private key
    /// is 80 bytes in the form of `mlDsa65EcdsaP384`'s. The wallet derives it
    /// from its seed, in a branch of its own.
    case mlDsa65EcdsaP384Hash256 = 14

    public var name: String {
        switch self {
        case .ecdsaSecp256k1: return "ECDSA secp256k1"
        case .bls12_381: return "BLS12-381"
        case .ecdsaHash160: return "ECDSA Hash160"
        case .bip13ScriptHash: return "BIP13 Script Hash"
        case .eddsa25519Hash160: return "EdDSA 25519 Hash160"
        case .mlDsa65: return "ML-DSA-65"
        case .mlKem768: return "ML-KEM-768"
        case .mlKem1024: return "ML-KEM-1024"
        case .slhDsaSha2128s: return "SLH-DSA-SHA2-128s"
        case .mlDsa65Hash256: return "ML-DSA-65 Hash256"
        case .ecdsaP384: return "ECDSA P-384"
        case .mlDsa65EcdsaP384: return "ML-DSA-65 ECDSA P-384"
        case .mlDsa44: return "ML-DSA-44"
        case .mlKem768EcdhP384: return "ML-KEM-768 ECDH P-384"
        case .mlDsa65EcdsaP384Hash256: return "ML-DSA-65 ECDSA P-384 Hash256"
        }
    }

    /// FFI representation value
    public var ffiValue: UInt8 {
        return self.rawValue
    }
}

// MARK: - Key Purpose

public enum KeyPurpose: UInt8, CaseIterable, Codable, Sendable, CustomStringConvertible {
    case authentication = 0
    case encryption = 1
    case decryption = 2
    case transfer = 3
    case system = 4
    case voting = 5
    case owner = 6

    public var name: String {
        switch self {
        case .authentication: return "Authentication"
        case .encryption: return "Encryption"
        case .decryption: return "Decryption"
        case .transfer: return "Transfer"
        case .system: return "System"
        case .voting: return "Voting"
        case .owner: return "Owner"
        }
    }

    public var description: String {
        switch self {
        case .authentication: return "Used for platform authentication"
        case .encryption: return "Used to encrypt data"
        case .decryption: return "Used to decrypt data"
        case .transfer: return "Used to transfer credits"
        case .system: return "System level operations"
        case .voting: return "Used for voting (masternodes)"
        case .owner: return "Owner key (masternodes)"
        }
    }

    /// FFI representation value
    public var ffiValue: UInt8 {
        return self.rawValue
    }
}

// MARK: - Security Level

/// DPP protocol ordering uses lower raw values for stricter security levels.
/// That means `SecurityLevel.master < .medium == true`; prefer named helpers
/// such as `meetsOrExceeds(_:)` at authorization call sites.
public enum SecurityLevel: UInt8, CaseIterable, Codable, Comparable, Sendable, CustomStringConvertible {
    case master = 0
    case critical = 1
    case high = 2
    case medium = 3

    public var name: String {
        switch self {
        case .master: return "Master"
        case .critical: return "Critical"
        case .high: return "High"
        case .medium: return "Medium"
        }
    }

    public var description: String {
        switch self {
        case .master: return "Highest security level - can perform any action"
        case .critical: return "Critical operations only"
        case .high: return "High security operations"
        case .medium: return "Standard operations"
        }
    }

    public static func < (lhs: SecurityLevel, rhs: SecurityLevel) -> Bool {
        lhs.rawValue < rhs.rawValue
    }

    /// Returns true when this level is at least as strict as the required level.
    public func meetsOrExceeds(_ required: SecurityLevel) -> Bool {
        rawValue <= required.rawValue
    }

    /// Returns true when this level is less strict than another level.
    public func isLessSecure(than other: SecurityLevel) -> Bool {
        rawValue > other.rawValue
    }

    /// FFI representation value
    public var ffiValue: UInt8 {
        return self.rawValue
    }
}

// MARK: - Identity Public Key

public struct IdentityPublicKey: Codable, Equatable, Sendable {
    public let id: KeyID
    public let purpose: KeyPurpose
    public let securityLevel: SecurityLevel
    public let contractBounds: ContractBounds?
    public let keyType: KeyType
    public let readOnly: Bool
    public let data: BinaryData
    public let disabledAt: TimestampMillis?

    /// Usage limit (protocol version 14): the credits this key may take
    /// from the identity over its whole lifetime. `nil` for a key
    /// registered without a budget, which may spend without a ceiling.
    ///
    /// A key carrying either limit is an `IdentityPublicKey::V1` on the
    /// wire (tagged `"$formatVersion": "1"`); a key with neither stays a
    /// version 0 key with the same bytes as ever.
    public let totalBudget: Credits?

    /// Usage limit (protocol version 14): the block time in milliseconds
    /// from which this key can no longer sign. `nil` for a key registered
    /// without an expiry, which never expires.
    public let expiresAt: TimestampMillis?

    /// Whether the key carries either usage limit, which is what makes it
    /// a version 1 key.
    public var hasLimits: Bool {
        totalBudget != nil || expiresAt != nil
    }

    /// Check if the key has expired at a deterministic block time
    /// (milliseconds). A key without an expiry never expires.
    public func isExpired(at timestamp: TimestampMillis) -> Bool {
        guard let expiresAt = expiresAt else { return false }
        return expiresAt <= timestamp
    }

    /// Check if the key has expired at a deterministic date. Convenience
    /// over ``isExpired(at:)-(TimestampMillis)`` for wall-clock callers;
    /// consensus compares against block time, so treat this as an estimate.
    public func isExpired(at date: Date = Date()) -> Bool {
        isExpired(at: TimestampMillis(date.timeIntervalSince1970 * 1000))
    }

    /// Check if the key is disabled at a deterministic timestamp.
    public func isDisabled(at timestamp: TimestampMillis) -> Bool {
        guard let disabledAt = disabledAt else { return false }
        return disabledAt <= timestamp
    }

    /// Check if the key is disabled at a deterministic date.
    public func isDisabled(at date: Date = Date()) -> Bool {
        isDisabled(at: TimestampMillis(date.timeIntervalSince1970 * 1000))
    }

    /// Check if the key is currently disabled.
    public var isDisabled: Bool {
        isDisabled(at: Date())
    }

    public init(
        id: KeyID,
        purpose: KeyPurpose,
        securityLevel: SecurityLevel,
        contractBounds: ContractBounds? = nil,
        keyType: KeyType,
        readOnly: Bool,
        data: BinaryData,
        disabledAt: TimestampMillis? = nil,
        totalBudget: Credits? = nil,
        expiresAt: TimestampMillis? = nil
    ) {
        self.id = id
        self.purpose = purpose
        self.securityLevel = securityLevel
        self.contractBounds = contractBounds
        self.keyType = keyType
        self.readOnly = readOnly
        self.data = data
        self.disabledAt = disabledAt
        self.totalBudget = totalBudget
        self.expiresAt = expiresAt
    }
}

// MARK: - Contract Bounds

/// What a key is limited to: the Swift model of `rs-dpp`'s `ContractBounds`,
/// with the same three cases. The `Codable` form is this type's own: its tag
/// for a document type bound is `singleContractDocumentType`, not Rust's
/// `documentType`.
public enum ContractBounds: Codable, Equatable, Sendable, CustomStringConvertible {
    /// The key is limited to one contract.
    case singleContract(id: Identifier)
    /// The key is limited to one document type of one contract.
    case singleContractDocumentType(id: Identifier, documentTypeName: String)
    /// The key is limited to the members of a contract group (protocol
    /// version 14). `id` is the id of the group, not of a contract.
    case contractGroup(id: Identifier)

    private enum CodingKeys: String, CodingKey {
        case type
        case id
        case documentType
    }

    private enum BoundType: String, Codable {
        case singleContract
        case singleContractDocumentType
        case contractGroup
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let type = try container.decode(BoundType.self, forKey: .type)

        switch type {
        case .singleContract:
            let id = try container.decode(Identifier.self, forKey: .id)
            self = .singleContract(id: id)
        case .singleContractDocumentType:
            let id = try container.decode(Identifier.self, forKey: .id)
            let documentType = try container.decode(String.self, forKey: .documentType)
            self = .singleContractDocumentType(id: id, documentTypeName: documentType)
        case .contractGroup:
            let id = try container.decode(Identifier.self, forKey: .id)
            self = .contractGroup(id: id)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)

        switch self {
        case .singleContract(let id):
            try container.encode(BoundType.singleContract, forKey: .type)
            try container.encode(id, forKey: .id)
        case .singleContractDocumentType(let id, let documentType):
            try container.encode(BoundType.singleContractDocumentType, forKey: .type)
            try container.encode(id, forKey: .id)
            try container.encode(documentType, forKey: .documentType)
        case .contractGroup(let id):
            try container.encode(BoundType.contractGroup, forKey: .type)
            try container.encode(id, forKey: .id)
        }
    }

    public var description: String {
        switch self {
        case .singleContract(let id):
            return "Limited to contract: \(id.toBase58String())"
        case .singleContractDocumentType(let id, let docType):
            return "Limited to \(docType) in contract: \(id.toBase58String())"
        case .contractGroup(let id):
            return "Limited to contract group: \(id.toBase58String())"
        }
    }

    /// The contract the key is limited to, or `nil` for a contract group
    /// bound, which names a group and no single contract.
    public var contractId: Identifier? {
        switch self {
        case .singleContract(let id):
            return id
        case .singleContractDocumentType(let id, _):
            return id
        case .contractGroup:
            return nil
        }
    }
}

// MARK: - Identity Models based on DPP

/// Main Identity structure representing a Dash Platform identity
public struct DPPIdentity: Identifiable, Codable, Equatable, Sendable {
    public let id: Identifier
    public let publicKeys: [KeyID: IdentityPublicKey]
    public let balance: Credits
    public let revision: Revision

    /// Get the identity ID as a base58 string
    public var idString: String {
        id.toBase58String()
    }

    /// Get the identity ID as hex
    public var idHex: String {
        id.toHexString()
    }

    /// Get formatted balance in DASH
    public var formattedBalance: String {
        let dashAmount = Double(balance) / 100_000_000_000 // 1 DASH = 100B credits
        return String(format: "%.8f DASH", dashAmount)
    }

    public init(id: Identifier, publicKeys: [KeyID: IdentityPublicKey], balance: Credits, revision: Revision) {
        self.id = id
        self.publicKeys = publicKeys
        self.balance = balance
        self.revision = revision
    }
}

// MARK: - Partial Identity

/// Represents a partially loaded identity (some data may not be fetched)
public struct PartialIdentity: Identifiable, Sendable {
    public let id: Identifier
    public let loadedPublicKeys: [KeyID: IdentityPublicKey]
    public let balance: Credits?
    public let revision: Revision?
    public let notFoundPublicKeys: Set<KeyID>

    /// Get the identity ID as a base58 string
    public var idString: String {
        id.toBase58String()
    }

    public init(id: Identifier, loadedPublicKeys: [KeyID: IdentityPublicKey], balance: Credits?, revision: Revision?, notFoundPublicKeys: Set<KeyID>) {
        self.id = id
        self.loadedPublicKeys = loadedPublicKeys
        self.balance = balance
        self.revision = revision
        self.notFoundPublicKeys = notFoundPublicKeys
    }
}

// MARK: - Identity Factory

extension DPPIdentity {
    /// Create a new identity with initial keys
    public static func create(
        id: Identifier,
        publicKeys: [IdentityPublicKey] = [],
        balance: Credits = 0
    ) -> DPPIdentity {
        let keysDict = Dictionary(uniqueKeysWithValues: publicKeys.map { ($0.id, $0) })
        return DPPIdentity(
            id: id,
            publicKeys: keysDict,
            balance: balance,
            revision: 0
        )
    }

    /// Create an identity from raw data
    public static func create(
        idData: Data,
        publicKeys: [IdentityPublicKey] = [],
        balance: Credits = 0
    ) -> DPPIdentity {
        let keysDict = Dictionary(uniqueKeysWithValues: publicKeys.map { ($0.id, $0) })
        return DPPIdentity(
            id: idData,
            publicKeys: keysDict,
            balance: balance,
            revision: 0
        )
    }
}
