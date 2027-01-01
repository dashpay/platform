import CoreFoundation
import Foundation

/// The identities area's own argument readers, on top of `DashSdkArguments`:
/// booleans, optional decimal strings, arrays, and the SDK types its calls
/// take (key rows, key sets, contract bounds, address amounts and
/// destinations, outpoints).
///
/// An object argument is read twice over: `DashSdkObject` for its scalar
/// fields and the raw `NSDictionary` for the fields `DashSdkObject` has no
/// reader for. A value that does not convert is a `bridge` error naming the
/// argument and field, never the value.
enum DashSdkIdentitiesArguments {
    /// An object argument or field: its reader and its raw fields.
    struct Object {
        let name: String
        let fields: NSDictionary
        let read: DashSdkObject

        init(_ value: Any?, _ name: String) throws {
            guard let given = DashSdkArguments.given(value) else {
                throw DashSdkBridgeError("\(name) is required")
            }
            guard let fields = given as? NSDictionary else {
                throw DashSdkBridgeError("\(name) must be an object")
            }
            self.name = name
            self.fields = fields
            read = DashSdkObject(name: name, fields: fields)
        }

        func path(_ key: String) -> String {
            "\(name).\(key)"
        }

        func bool(_ key: String) throws -> Bool {
            try DashSdkIdentitiesArguments.bool(fields[key], path(key))
        }

        func optionalUInt64(_ key: String) throws -> UInt64? {
            try read.optionalString(key).map { try DashSdkArguments.uint64($0, path(key)) }
        }

        func array(_ key: String) throws -> NSArray {
            try DashSdkIdentitiesArguments.array(fields[key], path(key))
        }

        func numbers(_ key: String) throws -> [UInt32] {
            try DashSdkArguments.numbers(fields[key], path(key))
        }

        /// None for an absent or `null` field.
        func optionalNumbers(_ key: String) throws -> [UInt32] {
            DashSdkArguments.given(fields[key]) == nil ? [] : try numbers(key)
        }

        func strings(_ key: String) throws -> [String] {
            try DashSdkIdentitiesArguments.strings(fields[key], path(key))
        }

        func identityKeys(_ key: String) throws -> [ManagedPlatformWallet.IdentityPubkey] {
            try DashSdkIdentitiesArguments.identityKeys(fields[key], path(key))
        }
    }

    static func bool(_ value: Any?, _ name: String) throws -> Bool {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let number = given as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(name) must be a boolean")
        }
        return number.boolValue
    }

    static func array(_ value: Any?, _ name: String) throws -> NSArray {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return elements
    }

    static func strings(_ value: Any?, _ name: String) throws -> [String] {
        try array(value, name).enumerated().map { index, element in
            try DashSdkArguments.string(element, "\(name)[\(index)]")
        }
    }

    /// Each element of an array of objects.
    static func objects(_ value: Any?, _ name: String) throws -> [Object] {
        try array(value, name).enumerated().map { index, element in
            try Object(element, "\(name)[\(index)]")
        }
    }

    // MARK: - SDK types

    static func keyType(_ number: UInt32, _ name: String) throws -> KeyType {
        guard let raw = UInt8(exactly: number), let value = KeyType(rawValue: raw) else {
            throw DashSdkBridgeError("\(name) is not a key type the Swift SDK knows")
        }
        return value
    }

    static func purpose(_ number: UInt32, _ name: String) throws -> KeyPurpose {
        guard let raw = UInt8(exactly: number), let value = KeyPurpose(rawValue: raw) else {
            throw DashSdkBridgeError("\(name) is not a key purpose the Swift SDK knows")
        }
        return value
    }

    static func securityLevel(_ number: UInt32, _ name: String) throws -> SecurityLevel {
        guard let raw = UInt8(exactly: number), let value = SecurityLevel(rawValue: raw) else {
            throw DashSdkBridgeError("\(name) is not a security level the Swift SDK knows")
        }
        return value
    }

    /// `ContractBounds`, or `nil` for an absent or `null` field.
    static func contractBounds(_ value: Any?, _ name: String) throws -> ManagedPlatformWallet.ContractBounds? {
        guard DashSdkArguments.given(value) != nil else { return nil }
        let bounds = try Object(value, name)
        let id = try bounds.read.id("id")
        switch try bounds.read.string("kind") {
        case "singleContract":
            return .singleContract(id: id)
        case "singleContractDocumentType":
            return .singleContractDocumentType(id: id, documentTypeName: try bounds.read.string("documentTypeName"))
        case "contractGroup":
            return .contractGroup(id: id)
        default:
            throw DashSdkBridgeError(
                "\(name).kind must be singleContract, singleContractDocumentType or contractGroup")
        }
    }

    /// An `IdentityKey` object.
    static func identityKey(_ value: Any?, _ name: String) throws -> ManagedPlatformWallet.IdentityPubkey {
        let key = try Object(value, name)
        return ManagedPlatformWallet.IdentityPubkey(
            keyId: try key.read.number("keyId"),
            keyType: try keyType(try key.read.number("keyType"), key.path("keyType")),
            purpose: try purpose(try key.read.number("purpose"), key.path("purpose")),
            securityLevel: try securityLevel(try key.read.number("securityLevel"), key.path("securityLevel")),
            pubkeyBytes: try DashSdkArguments.bytes(try key.read.string("publicKey"), key.path("publicKey")),
            readOnly: try key.bool("readOnly"),
            contractBounds: try contractBounds(key.fields["contractBounds"], key.path("contractBounds")),
            totalBudget: try key.optionalUInt64("totalBudget"),
            expiresAt: try key.optionalUInt64("expiresAt"))
    }

    static func identityKeys(_ value: Any?, _ name: String) throws -> [ManagedPlatformWallet.IdentityPubkey] {
        try array(value, name).enumerated().map { index, element in
            try identityKey(element, "\(name)[\(index)]")
        }
    }

    /// An `AddressCredits` object's fields: the address type byte, the
    /// 20-byte hash and the credits.
    static func addressCredits(_ value: Any?, _ name: String) throws -> (addressType: UInt8, hash: Data, credits: UInt64) {
        let entry = try Object(value, name)
        guard let addressType = UInt8(exactly: try entry.read.number("addressType")) else {
            throw DashSdkBridgeError("\(entry.path("addressType")) must be an integer from 0 to 255")
        }
        return (
            addressType: addressType,
            hash: try DashSdkArguments.bytes(try entry.read.string("hash"), length: 20, entry.path("hash")),
            credits: try entry.read.uint64("credits"))
    }

    static func addressCreditsList(_ value: Any?, _ name: String) throws -> [(addressType: UInt8, hash: Data, credits: UInt64)] {
        try array(value, name).enumerated().map { index, element in
            try addressCredits(element, "\(name)[\(index)]")
        }
    }

    /// An `AddressDestinationCredits` object: the address's storage bytes,
    /// passed as they are (Rust decodes them), and the credits.
    static func destinationCredit(_ value: Any?, _ name: String) throws -> PlatformAddressDestinationCredit {
        let entry = try Object(value, name)
        return PlatformAddressDestinationCredit(
            destination: PlatformAddressDestination(
                storageBytes: try DashSdkArguments.bytes(try entry.read.string("destination"), entry.path("destination"))),
            credits: try entry.read.uint64("credits"))
    }

    static func destinationCredits(_ value: Any?, _ name: String) throws -> [PlatformAddressDestinationCredit] {
        try array(value, name).enumerated().map { index, element in
            try destinationCredit(element, "\(name)[\(index)]")
        }
    }

    /// A `RegistrationKeySet` object: the slot that derived the keys, and the
    /// keys. Its other fields (those of a `NewIdentityKeySet`) are not read.
    static func registrationKeySet(_ value: Any?, _ name: String) throws
        -> (identityIndex: UInt32, keys: [ManagedPlatformWallet.IdentityPubkey])
    {
        let keySet = try Object(value, name)
        return (identityIndex: try keySet.read.number("identityIndex"), keys: try keySet.identityKeys("keys"))
    }

    /// An `OutPoint` object: the txid given in display order, as the
    /// wire-order bytes the Swift SDK takes (`DashSdkArguments.txid`), and
    /// the output index.
    static func outPoint(_ value: Any?, _ name: String) throws -> (txid: Data, vout: UInt32) {
        let outPoint = try Object(value, name)
        return (txid: try outPoint.read.txid("txid"), vout: try outPoint.read.number("vout"))
    }

    /// An `OutPoint` object as the SDK's own outpoint type.
    static func builtOutPoint(_ value: Any?, _ name: String) throws -> AssetLockBuiltOutPoint {
        let given = try outPoint(value, name)
        let vout = withUnsafeBytes(of: given.vout.littleEndian) { Data($0) }
        guard let built = AssetLockBuiltOutPoint(rawBytes: given.txid + vout) else {
            throw DashSdkBridgeError("\(name) is not an outpoint")
        }
        return built
    }

    /// A `KeyLimitsUpdatePreview` object, as `previewIdentityKeyLimitsUpdate`
    /// returned it.
    static func keyLimitsPreview(_ value: Any?, _ name: String) throws -> ManagedPlatformWallet.IdentityKeyLimitsUpdatePreview {
        let preview = try Object(value, name)
        return ManagedPlatformWallet.IdentityKeyLimitsUpdatePreview(
            identityId: try preview.read.id("identityId"),
            keyId: try preview.read.number("keyId"),
            signingKeyId: try preview.read.number("signingKeyId"),
            currentTotalBudget: try preview.optionalUInt64("currentTotalBudget"),
            currentExpiresAt: try preview.optionalUInt64("currentExpiresAt"),
            newTotalBudget: try preview.optionalUInt64("newTotalBudget"),
            newExpiresAt: try preview.optionalUInt64("newExpiresAt"))
    }
}

/// The identities area's results as plain values: the shapes of
/// `src/NativeDashSdkIdentities.ts`. Encodings as `DashSdkMarshal`: bytes as
/// lowercase hex, 64-bit quantities as decimal strings.
enum DashSdkIdentitiesMarshal {
    /// A JSON value the Swift SDK parsed from Rust's JSON (an object or an
    /// array), written back as JSON text with sorted keys. The text crosses
    /// the bridge as a string: React Native would turn its numbers into
    /// doubles.
    static func jsonText(_ value: Any) throws -> String {
        guard JSONSerialization.isValidJSONObject(value) else {
            throw DashSdkBridgeError("the Swift SDK's answer cannot be written as JSON")
        }
        let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys, .withoutEscapingSlashes])
        return String(decoding: data, as: UTF8.self)
    }

    static func optionalDecimal(_ value: UInt64?) -> Any {
        DashSdkMarshal.orNull(value.map(DashSdkMarshal.decimal))
    }

    /// An `Int64` column that carries an unsigned 64-bit value by its bit
    /// pattern, as the SDK stores credits and revisions.
    static func storedDecimal(_ value: Int64) -> String {
        DashSdkMarshal.decimal(UInt64(bitPattern: value))
    }

    /// Milliseconds since 1970, as a decimal string.
    static func millis(_ date: Date) -> String {
        let milliseconds = (date.timeIntervalSince1970 * 1000).rounded(.down)
        return DashSdkMarshal.decimal(milliseconds > 0 ? UInt64(milliseconds) : 0)
    }

    static func contractBounds(_ bounds: ManagedPlatformWallet.ContractBounds?) -> Any {
        switch bounds {
        case .none:
            return NSNull()
        case .singleContract(let id):
            return ["kind": "singleContract", "id": DashSdkMarshal.hex(id)]
        case .singleContractDocumentType(let id, let documentTypeName):
            return ["kind": "singleContractDocumentType", "id": DashSdkMarshal.hex(id),
                    "documentTypeName": documentTypeName]
        case .contractGroup(let id):
            return ["kind": "contractGroup", "id": DashSdkMarshal.hex(id)]
        }
    }

    static func identityKey(_ key: ManagedPlatformWallet.IdentityPubkey) -> [String: Any] {
        [
            "keyId": key.keyId,
            "keyType": key.keyType.rawValue,
            "purpose": key.purpose.rawValue,
            "securityLevel": key.securityLevel.rawValue,
            "publicKey": DashSdkMarshal.hex(key.pubkeyBytes),
            "readOnly": key.readOnly,
            "contractBounds": contractBounds(key.contractBounds),
            "totalBudget": optionalDecimal(key.totalBudget),
            "expiresAt": optionalDecimal(key.expiresAt),
        ]
    }

    /// `TrackedAssetLock`; the SDK's wire-order txid is written in display
    /// order (`DashSdkMarshal.displayHex`).
    static func trackedAssetLock(_ lock: PlatformWalletManager.TrackedAssetLockSnapshot) -> [String: Any] {
        [
            "outPointTxid": DashSdkMarshal.displayHex(lock.outpointTxid),
            "outPointVout": lock.outpointVout,
            "fundingType": lock.lockType,
            "status": lock.status,
            "registrationIndex": lock.registrationIndex,
            "instantLockPresent": lock.instantLockPresent,
            "chainLockHeight": lock.chainLockHeight,
            "identityRecipient": DashSdkMarshal.orNull(lock.identityRecipient.map(DashSdkMarshal.hex)),
            "identityRecipientUnassigned": lock.identityRecipientUnassigned,
        ]
    }

    /// `UnfinishedAssetLock`; the txid in display order, as
    /// `trackedAssetLock` writes it.
    static func unfinishedAssetLock(_ lock: UnfinishedAssetLock) -> [String: Any] {
        [
            "outPointTxid": DashSdkMarshal.displayHex(lock.outPoint.txid),
            "outPointVout": lock.outPoint.vout,
            "fundingType": lock.fundingType.rawValue,
            "status": lock.status.rawValue,
            "amountDuffs": DashSdkMarshal.decimal(lock.amountDuffs),
            "action": unfinishedAssetLockAction(lock.action),
            "acknowledged": lock.acknowledged,
        ]
    }

    private static func unfinishedAssetLockAction(_ action: UnfinishedAssetLock.Action) -> [String: Any] {
        func row(_ kind: String, identityIndex: UInt32? = nil, identityId: Data? = nil) -> [String: Any] {
            [
                "kind": kind,
                "identityIndex": DashSdkMarshal.orNull(identityIndex),
                "identityId": DashSdkMarshal.orNull(identityId.map(DashSdkMarshal.hex)),
            ]
        }
        switch action {
        case .registerIdentity(let identityIndex): return row("registerIdentity", identityIndex: identityIndex)
        case .registrationSlotTaken(let identityIndex):
            return row("registrationSlotTaken", identityIndex: identityIndex)
        case .topUpIdentity(let identityId): return row("topUpIdentity", identityId: identityId)
        case .loadIdentity(let identityIndex): return row("loadIdentity", identityIndex: identityIndex)
        case .assignRecipient: return row("assignRecipient")
        }
    }

    static func storedIdentity(_ row: PersistentIdentity) -> [String: Any] {
        [
            "identityId": DashSdkMarshal.hex(row.identityId),
            "walletId": DashSdkMarshal.orNull(row.wallet.map { DashSdkMarshal.hex($0.walletId) }),
            "identityIndex": row.identityIndex,
            "balance": storedDecimal(row.balance),
            "revision": storedDecimal(row.revision),
            "isLocal": row.isLocal,
            "alias": DashSdkMarshal.orNull(row.alias),
            "dpnsName": DashSdkMarshal.orNull(row.dpnsName),
            // The stored pick outlives a sale of the name; report it only while owned.
            "mainDpnsName": DashSdkMarshal.orNull(row.ownedMainDpnsName),
            "identityType": row.identityType,
            "createdAt": millis(row.createdAt),
            "lastUpdated": millis(row.lastUpdated),
            "lastSyncedAt": DashSdkMarshal.orNull(row.lastSyncedAt.map(millis)),
        ]
    }

    static func storedIdentityKey(_ row: PersistentPublicKey) -> [String: Any] {
        [
            // The column is an `Int32` holding the key's `UInt32` id by its
            // bit pattern.
            "keyId": UInt32(bitPattern: row.keyId),
            "purpose": row.purpose,
            "securityLevel": row.securityLevel,
            "keyType": row.keyType,
            "readOnly": row.readOnly,
            "disabledAt": DashSdkMarshal.orNull(row.disabledAt.map(storedDecimal)),
            "totalBudget": DashSdkMarshal.orNull(row.totalBudget.map(storedDecimal)),
            "expiresAt": DashSdkMarshal.orNull(row.expiresAt.map(storedDecimal)),
            "publicKey": DashSdkMarshal.hex(row.publicKeyData),
            "contractBoundsKind": DashSdkMarshal.orNull(row.contractBoundsKind),
            "contractBoundsData": DashSdkMarshal.orNull(row.contractBoundsData.map(DashSdkMarshal.hex)),
            "contractBoundsDocumentTypeName": DashSdkMarshal.orNull(row.contractBoundsDocumentTypeName),
            "hasPrivateKey": row.privateKeyKeychainIdentifier != nil,
        ]
    }

    static func registrationKeyPreview(_ preview: ManagedPlatformWallet.IdentityRegistrationKeyPreview) -> [String: Any] {
        [
            "identityIndex": preview.identityIndex,
            "derivationPath": preview.derivationPath,
            "publicKey": DashSdkMarshal.hex(preview.publicKeyData),
            "privateKey": DashSdkMarshal.hex(preview.privateKeyData),
            "privateKeyWif": preview.privateKeyWIF,
        ]
    }

    static func withdrawal(_ withdrawal: IdentityWithdrawal) -> [String: Any] {
        [
            "id": DashSdkMarshal.hex(withdrawal.id),
            "ownerId": DashSdkMarshal.hex(withdrawal.ownerId),
            "amountCredits": DashSdkMarshal.decimal(withdrawal.amountCredits),
            "coreFeePerByte": withdrawal.coreFeePerByte,
            "status": withdrawal.status.rawValue,
            "statusLabel": withdrawal.statusLabel,
            "isFinal": withdrawal.isFinal,
            "destination": DashSdkMarshal.orNull(withdrawal.destination),
            "outputScript": DashSdkMarshal.hex(withdrawal.outputScript),
            "transactionIndex": optionalDecimal(withdrawal.transactionIndex),
            "transactionSignHeight": DashSdkMarshal.orNull(withdrawal.transactionSignHeight),
            "createdAtMs": DashSdkMarshal.decimal(withdrawal.createdAtMs),
            "updatedAtMs": DashSdkMarshal.decimal(withdrawal.updatedAtMs),
        ]
    }

    static func keyLimitsPreview(_ preview: ManagedPlatformWallet.IdentityKeyLimitsUpdatePreview) -> [String: Any] {
        [
            "identityId": DashSdkMarshal.hex(preview.identityId),
            "keyId": preview.keyId,
            "signingKeyId": preview.signingKeyId,
            "currentTotalBudget": optionalDecimal(preview.currentTotalBudget),
            "currentExpiresAt": optionalDecimal(preview.currentExpiresAt),
            "newTotalBudget": optionalDecimal(preview.newTotalBudget),
            "newExpiresAt": optionalDecimal(preview.newExpiresAt),
        ]
    }

    /// The remaining budgets by key id, as entries in key id order.
    static func remainingBudgets(_ budgets: [UInt32: UInt64?]) -> [[String: Any]] {
        budgets.keys.sorted().map { keyId in
            ["keyId": keyId, "remaining": optionalDecimal(budgets[keyId] ?? nil)]
        }
    }
}
