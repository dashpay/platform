import Foundation
import SwiftData

/// SwiftData model for persisting document type definitions
@Model
public final class PersistentDocumentType {
    @Attribute(.unique) public var id: Data
    public var contractId: Data
    public var name: String

    /// The whole document type dictionary as JSON, with its property type
    /// shorthands (protocol version 14: `"type": "identifier"`, or
    /// `"type": "bytes"` with a `size`) written in full as the byte arrays
    /// they stand for, so every reader sees one form. `DataContractParser`
    /// stores Rust's long-form view of the contract here; the contract as
    /// sent is the parent's `PersistentDataContract.serializedContract` and
    /// `binarySerialization`.
    public var schemaJSON: Data
    /// The `properties` of `schemaJSON`, written the same way.
    public var propertiesJSON: Data

    // Document behavior settings
    public var documentsKeepHistory: Bool
    public var documentsMutable: Bool
    public var documentsCanBeDeleted: Bool
    public var documentsTransferable: Bool

    // indexOnly storage mode (meta-schema v3, protocol version 14): no
    // stored rows — the index entries ARE the documents
    public var indexOnly: Bool = false

    // Required fields
    public var requiredFieldsJSON: Data?

    // Security
    public var securityLevel: Int

    // Trade and creation restrictions
    public var tradeMode: Int
    public var creationRestrictionMode: Int

    // Identity encryption keys
    public var requiresIdentityEncryptionBoundedKey: Bool
    public var requiresIdentityDecryptionBoundedKey: Bool

    // Timestamps
    public var createdAt: Date
    public var lastAccessedAt: Date

    // Relationship to data contract
    public var dataContract: PersistentDataContract?

    // Relationship to documents
    @Relationship(deleteRule: .cascade, inverse: \PersistentDocument.documentType_relation)
    public var documents: [PersistentDocument]?

    // Relationship to indices
    @Relationship(deleteRule: .cascade, inverse: \PersistentIndex.documentType)
    public var indices: [PersistentIndex]?

    // Relationship to properties
    @Relationship(deleteRule: .cascade, inverse: \PersistentProperty.documentType)
    public var propertiesList: [PersistentProperty]?

    public init(contractId: Data, name: String, schemaJSON: Data, propertiesJSON: Data) {
        // Create unique ID by combining contract ID and name
        var idData = contractId
        idData.append(name.data(using: .utf8) ?? Data())
        self.id = idData

        self.contractId = contractId
        self.name = name
        self.schemaJSON = schemaJSON
        self.propertiesJSON = propertiesJSON
        self.documentsKeepHistory = false
        self.documentsMutable = true
        self.documentsCanBeDeleted = true
        self.documentsTransferable = false
        self.securityLevel = 0
        self.tradeMode = 0
        self.creationRestrictionMode = 0
        self.requiresIdentityEncryptionBoundedKey = false
        self.requiresIdentityDecryptionBoundedKey = false
        self.createdAt = Date()
        self.lastAccessedAt = Date()
    }
}

// MARK: - Computed Properties
extension PersistentDocumentType {
    public var contractIdBase58: String {
        contractId.toBase58String()
    }

    public var schema: [String: Any]? {
        try? JSONSerialization.jsonObject(with: schemaJSON, options: []) as? [String: Any]
    }

    public var properties: [String: Any]? {
        try? JSONSerialization.jsonObject(with: propertiesJSON, options: []) as? [String: Any]
    }

    public var persistentProperties: [PersistentProperty]? {
        return propertiesList
    }

    public var requiredFields: [String]? {
        guard let data = requiredFieldsJSON else { return nil }
        return try? JSONSerialization.jsonObject(with: data, options: []) as? [String]
    }

    /// The type's `immutable` / `immutableAllowSetting` keywords (protocol
    /// version 14), read off the persisted schema.
    ///
    /// Derived rather than stored in columns of its own: `schemaJSON` already
    /// holds the whole document type dictionary (property type shorthands
    /// written in full, every other keyword as sent), so the keywords
    /// are persisted with every contract the parser writes, and a new stored
    /// property would move this model's entity hash. That costs a schema
    /// version and a fixture store (see `DashModelContainer.modelTypes` and
    /// `DashModelMigrationTests`), which a display-only keyword does not
    /// justify. `indexOnly` predates that discipline and kept its column.
    public var immutability: DocumentTypeImmutability {
        DocumentTypeImmutability(documentTypeSchema: schema)
    }

    /// Whether the type is private (protocol version 15): its schema
    /// declares the `private` keyword. A private type's documents are
    /// fixed-size encrypted entries, appended by an anonymous transition paid
    /// from the shielded pool; nobody owns, replaces or deletes one, the type
    /// takes no ordinary document and refuses document queries, and a reader
    /// finds its own entries by trying to open each
    /// (`ManagedPlatformWallet.readPrivateDocumentEntries`).
    ///
    /// Derived from the persisted schema rather than stored, for the same
    /// reason as `immutability`: `DataContractParser` keeps the whole type
    /// dictionary in `schemaJSON`, the keyword included.
    public var isPrivate: Bool {
        Self.declaresPrivate(inDocumentTypeSchema: schema)
    }

    /// The bytes each entry of a private type takes, the `entrySize` of its
    /// `"private": { "entrySize": n }` declaration, or `nil` when the type is
    /// not private (or the declaration holds no integer `entrySize`, which a
    /// registered contract cannot: DPP refuses it). Read as declared, not
    /// validated; see `isPrivate`.
    public var privateEntrySize: Int? {
        Self.privateEntrySize(inDocumentTypeSchema: schema)
    }

    /// Whether a document type's schema dictionary declares `private`.
    public static func declaresPrivate(inDocumentTypeSchema schema: [String: Any]?) -> Bool {
        schema?["private"] != nil
    }

    /// The `entrySize` of a document type schema's `private` declaration,
    /// or `nil` when it declares none or holds no integer `entrySize`.
    public static func privateEntrySize(inDocumentTypeSchema schema: [String: Any]?) -> Int? {
        guard let declaration = schema?["private"] as? [String: Any],
              let number = declaration["entrySize"] as? NSNumber,
              // A Bool also bridges to NSNumber: not an entry size
              CFGetTypeID(number) != CFBooleanGetTypeID()
        else {
            return nil
        }
        return number as? Int
    }

    /// Top-level properties frozen at document creation, sorted. Empty when
    /// the type declares no `immutable` list.
    public var immutableProperties: [String] {
        immutability.immutableProperties
    }

    /// The `immutable` entries a replace may still set while the stored
    /// document has no value for them, sorted. Empty when none are declared.
    public var immutableAllowSetting: [String] {
        immutability.immutableAllowSetting
    }

    /// Every typed array property the type declares (protocol version 14),
    /// those nested in object properties included under their dotted path
    /// (`"team.leads"`), sorted by path. Empty when it declares none.
    ///
    /// Derived from the persisted schema rather than stored, for the same
    /// reason as `immutability`: `schemaJSON` holds the whole document type
    /// dictionary, element schemas included and an `items` property type
    /// shorthand written in full (so an identifier element reads as
    /// `.identifier`, a `bytes` one as `.byteArray`), and a new stored
    /// property on this model or on `PersistentProperty` would move an entity
    /// hash, which costs a schema version and a fixture store (see
    /// `DashModelContainer.modelTypes` and `DashModelMigrationTests`).
    /// `PersistentProperty` keeps a typed array as an ordinary `"array"` row
    /// with `byteArray` false and its element counts in `minItems` /
    /// `maxItems`.
    public var typedArrays: [DocumentTypedArray] {
        DocumentTypedArray.all(inDocumentTypeSchema: schema)
    }

    /// The typed array declared as the top-level property `name`, or `nil`
    /// when that property is absent or is not a typed array (a byte array
    /// among them). Read off the persisted schema; see `typedArrays`.
    public func typedArray(named name: String) -> DocumentTypedArray? {
        DocumentTypedArray.named(name, inDocumentTypeSchema: schema)
    }

    /// Whether the persisted schema carries the `propertyConstraints` keyword
    /// (protocol version 14). Says nothing about the rules themselves: those
    /// are read by `propertyConstraints(using:)`, which parses them in Rust.
    public var declaresPropertyConstraints: Bool {
        schema?["propertyConstraints"] != nil
    }

    /// The type's `propertyConstraints` rules, in name order: what
    /// `SDK.documentPropertyConstraints(serializedContract:documentType:)`
    /// reads from the parent contract's stored platform serialization
    /// (`PersistentDataContract.binarySerialization`) at `sdk`'s protocol
    /// version. Nothing is stored for them: like `immutability`, they are
    /// derived on demand, so the model's entity hash does not move.
    ///
    /// - Throws: `SDKError.invalidState` when the parent contract has no
    ///   stored serialization, or what the SDK call throws.
    public func propertyConstraints(using sdk: SDK) throws -> [DocumentPropertyConstraint] {
        try sdk.documentPropertyConstraints(
            serializedContract: storedContractSerialization(),
            documentType: name
        )
    }

    /// What this type charges for `action`, with the agreement to hand the
    /// write, or `nil` when it charges nothing: what
    /// `SDK.documentActionFeeQuote(serializedContract:documentType:action:feeMultiplier:)`
    /// reads from the parent contract's stored platform serialization. That
    /// must be the contract the user is shown.
    ///
    /// - Throws: `SDKError.invalidState` when the parent contract has no
    ///   stored serialization, or what the SDK call throws.
    public func actionFeeQuote(
        for action: DocumentFeeAction,
        feeMultiplier: AgreedFeeMultiplier,
        using sdk: SDK
    ) throws -> DocumentActionFeeQuote? {
        try sdk.documentActionFeeQuote(
            serializedContract: storedContractSerialization(),
            documentType: name,
            action: action,
            feeMultiplier: feeMultiplier
        )
    }

    /// The first `propertyConstraints` rule a document of this type, created
    /// with `propertiesJSON` and owned by `ownerId`, would break, or `nil`
    /// when it meets every rule judged: what
    /// `SDK.checkDocumentPropertyConstraints(serializedContract:documentType:propertiesJSON:ownerId:)`
    /// reports for the parent contract's stored platform serialization. As
    /// there, the device clock stands in for the create's block time, a
    /// stored time, height or revision read through `$old.` reads 0, and a
    /// rule reading a block height the create records, a `countOf` or `sumOf`
    /// total or a value of a referenced document is not judged.
    ///
    /// - Throws: `SDKError.invalidState` when the parent contract has no
    ///   stored serialization, or what the SDK call throws.
    public func propertyConstraintViolation(
        propertiesJSON: String,
        ownerId: Identifier,
        using sdk: SDK
    ) throws -> PropertyConstraintViolation? {
        try sdk.checkDocumentPropertyConstraints(
            serializedContract: storedContractSerialization(),
            documentType: name,
            propertiesJSON: propertiesJSON,
            ownerId: ownerId
        )
    }

    /// The parent contract's stored platform serialization.
    private func storedContractSerialization() throws -> Data {
        guard let serialization = dataContract?.binarySerialization, !serialization.isEmpty else {
            throw SDKError.invalidState(
                "The data contract \(contractIdBase58) has no stored serialization; download it again"
            )
        }
        return serialization
    }

    /// How many documents of this type are stored. Counted through the parent
    /// contract: `documents` misses rows stored before the app linked them to
    /// their type.
    public var documentCount: Int {
        dataContract?.documents.filter { $0.documentType == name }.count ?? 0
    }
}
