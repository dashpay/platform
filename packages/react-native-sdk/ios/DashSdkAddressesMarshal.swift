import Foundation

/// The Platform address area's own argument readers, beside the shared
/// `DashSdkArguments`: booleans, arrays, an array field of an object
/// argument, and the byte-sized numbers and fixed-length hashes its SDK
/// types take. Same rules: a refusal is a `bridge` error naming the argument,
/// never its value.
enum DashSdkAddressesArguments {
    /// A P2PKH or P2SH address hash.
    static let hashLength = 20
    /// A P2PQKH address hash, and a branch's `expectedHash`. A txid is read
    /// by `DashSdkObject.txid`, in display order.
    static let hash32Length = 32

    /// A required boolean (`DashSdkArguments.optionalBoolean`, then present).
    static func boolean(_ value: Any?, _ name: String) throws -> Bool {
        guard let given = try DashSdkArguments.optionalBoolean(value, name) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        return given
    }

    /// A required array, each element read by `element` with its index in
    /// the name (`outputs[0]`).
    static func array<Element>(
        _ value: Any?, _ name: String, _ element: (Any?, String) throws -> Element
    ) throws -> [Element] {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, item in
            try element(item, "\(name)[\(index)]")
        }
    }

    /// A required array of objects.
    static func objects(_ value: Any?, _ name: String) throws -> [DashSdkObject] {
        try array(value, name) { item, path in try DashSdkArguments.object(item, path) }
    }

    /// A required array of hex strings of any length.
    static func byteStrings(_ value: Any?, _ name: String) throws -> [Data] {
        try array(value, name) { item, path in
            try DashSdkArguments.bytes(try DashSdkArguments.string(item, path), path)
        }
    }

    /// The required array-of-objects field `key` of the object argument
    /// `value` (named `name`), which must itself be an object.
    static func objectsField(_ value: Any?, _ name: String, _ key: String) throws -> [DashSdkObject] {
        _ = try DashSdkArguments.object(value, name)
        let fields = DashSdkArguments.given(value) as? NSDictionary
        return try objects(fields?[key], "\(name).\(key)")
    }

    /// A number the Swift SDK takes as `UInt8`: an address or key type.
    static func byte(_ value: UInt32, _ name: String) throws -> UInt8 {
        guard let byte = UInt8(exactly: value) else {
            throw DashSdkBridgeError("\(name) must be an integer from 0 to 255")
        }
        return byte
    }

    /// A required unsigned 64-bit decimal string argument.
    static func uint64(_ value: Any?, _ name: String) throws -> UInt64 {
        try DashSdkArguments.uint64(try DashSdkArguments.string(value, name), name)
    }

    /// A required hex argument of exactly `length` bytes.
    static func bytes(_ value: Any?, length: Int, _ name: String) throws -> Data {
        try DashSdkArguments.bytes(try DashSdkArguments.string(value, name), length: length, name)
    }

    /// A required hex argument of any length.
    static func bytes(_ value: Any?, _ name: String) throws -> Data {
        try DashSdkArguments.bytes(try DashSdkArguments.string(value, name), name)
    }

    // MARK: - Fields of an object

    static func byte(_ object: DashSdkObject, _ key: String) throws -> UInt8 {
        try byte(try object.number(key), "\(object.name).\(key)")
    }

    static func optionalByte(_ object: DashSdkObject, _ key: String) throws -> UInt8? {
        try object.optionalNumber(key).map { try byte($0, "\(object.name).\(key)") }
    }

    static func hash(_ object: DashSdkObject, _ key: String, length: Int) throws -> Data {
        try DashSdkArguments.bytes(try object.string(key), length: length, "\(object.name).\(key)")
    }

    static func anyBytes(_ object: DashSdkObject, _ key: String) throws -> Data {
        try DashSdkArguments.bytes(try object.string(key), "\(object.name).\(key)")
    }

    /// What a funding recipient's `credits` holds for the remainder recipient
    /// (`FUNDING_REMAINDER` in `src/addresses.ts`).
    static let fundingRemainder = "remainder"

    /// A funding recipient's required `credits`: a decimal amount, or
    /// `"remainder"`, which becomes the Swift SDK's `nil` credits. Not
    /// `null`: React Native drops a `null` field of an object unless the
    /// host turns on `enableModuleArgumentNSNullConversionIOS`, so `null`
    /// could not be told from a missing field, which is refused here.
    static func fundingCredits(_ object: DashSdkObject, _ key: String) throws -> UInt64? {
        let text = try object.string(key)
        if text == fundingRemainder {
            return nil
        }
        return try DashSdkArguments.uint64(text, "\(object.name).\(key)")
    }

    // MARK: - The SDK's argument types

    /// `[PlatformAddressCreditOutput]` as the Swift SDK's `TransferOutput`s.
    static func creditOutputs(_ value: Any?, _ name: String) throws -> [ManagedPlatformAddressWallet.TransferOutput] {
        try objects(value, name).map { output in
            ManagedPlatformAddressWallet.TransferOutput(
                addressType: try byte(output, "addressType"),
                hash: try hash(output, "hash", length: hashLength),
                credits: try output.uint64("credits"))
        }
    }

    /// `[PlatformAddressDestinationCredit]`.
    static func destinationCredits(_ value: Any?, _ name: String) throws -> [PlatformAddressDestinationCredit] {
        try objects(value, name).map { row in
            PlatformAddressDestinationCredit(
                destination: PlatformAddressDestination(storageBytes: try anyBytes(row, "destination")),
                credits: try row.uint64("credits"))
        }
    }

    /// `[PlatformAddressFundingRecipient]`, the array field `key` of `args`.
    static func fundingRecipients(
        _ args: Any?, _ name: String, _ key: String
    ) throws -> [ManagedPlatformAddressWallet.FundFromAssetLockRecipient] {
        try objectsField(args, name, key).map { row in
            ManagedPlatformAddressWallet.FundFromAssetLockRecipient(
                addressType: try byte(row, "addressType"),
                hash: try hash(row, "hash", length: hashLength),
                credits: try fundingCredits(row, "credits"))
        }
    }

    /// `[PlatformAddressDestinationFunding]`, the array field `key` of `args`.
    static func destinationFundings(
        _ args: Any?, _ name: String, _ key: String
    ) throws -> [PlatformAddressDestinationFunding] {
        try objectsField(args, name, key).map { row in
            PlatformAddressDestinationFunding(
                destination: PlatformAddressDestination(storageBytes: try anyBytes(row, "destination")),
                credits: try fundingCredits(row, "credits"))
        }
    }

    /// `[PostQuantumAddress]` as the Swift SDK's `P2pqkhAddress`es, copied
    /// field for field from what this module returned.
    static func postQuantumAddresses(
        _ value: Any?, _ name: String
    ) throws -> [ManagedPlatformAddressWallet.P2pqkhAddress] {
        try objects(value, name).map { row in
            ManagedPlatformAddressWallet.P2pqkhAddress(
                hash: try hash(row, "hash", length: hash32Length),
                destination: PlatformAddressDestination(storageBytes: try anyBytes(row, "destination")),
                bech32m: try row.string("bech32m"))
        }
    }
}

/// The Platform address area's results as plain values: dictionaries,
/// arrays, strings, numbers, booleans and `NSNull`. Every field is copied;
/// nothing is renamed, filtered, sorted or defaulted.
enum DashSdkAddressesMarshal {
    typealias Wallet = ManagedPlatformAddressWallet

    /// Milliseconds since 1970 of a stored date, as a decimal string. A date
    /// no `Int64` of milliseconds can hold (none SwiftData stores) is `"0"`.
    static func millis(_ date: Date) -> String {
        guard let millis = Int64(exactly: (date.timeIntervalSince1970 * 1000).rounded(.down)) else {
            return "0"
        }
        return String(millis)
    }

    // MARK: - The wallet's Platform addresses

    /// `PlatformAddressRow`: one `PersistentPlatformAddress`.
    static func platformAddressRow(_ row: PersistentPlatformAddress) -> [String: Any] {
        [
            "address": row.address,
            "addressType": NSNumber(value: row.addressType),
            "addressHash": DashSdkMarshal.hex(row.addressHash),
            "publicKey": DashSdkMarshal.hex(row.publicKey),
            "accountIndex": NSNumber(value: row.accountIndex),
            "addressIndex": NSNumber(value: row.addressIndex),
            "derivationPath": row.derivationPath,
            "isUsed": row.isUsed,
            "balance": DashSdkMarshal.decimal(row.balance),
            "nonce": NSNumber(value: row.nonce),
            "firstSeenHeight": NSNumber(value: row.firstSeenHeight),
            "lastSeenHeight": DashSdkMarshal.decimal(row.lastSeenHeight),
            "createdAtMs": millis(row.createdAt),
            "lastUpdatedMs": millis(row.lastUpdated),
        ]
    }

    /// `PlatformAddressBalance`.
    static func addressBalance(_ entry: Wallet.AddressBalance) -> [String: Any] {
        [
            "addressType": NSNumber(value: entry.addressType),
            "hash": DashSdkMarshal.hex(entry.hash),
            "credits": DashSdkMarshal.decimal(entry.balance),
        ]
    }

    /// `PlatformAddressUpdatedBalance`.
    static func updatedBalance(_ entry: Wallet.UpdatedBalance) -> [String: Any] {
        [
            "addressType": NSNumber(value: entry.addressType),
            "hash": DashSdkMarshal.hex(entry.hash),
            "balance": DashSdkMarshal.decimal(entry.balance),
            "nonce": NSNumber(value: entry.nonce),
            "accountIndex": NSNumber(value: entry.accountIndex),
            "addressIndex": NSNumber(value: entry.addressIndex),
        ]
    }

    static func updatedBalances(_ entries: [Wallet.UpdatedBalance]) -> [[String: Any]] {
        entries.map(updatedBalance)
    }

    /// `PlatformAddressBalanceHistory`.
    static func balanceHistory(_ history: Wallet.BalanceHistory) -> [String: Any] {
        [
            "recent": history.recent.map { entry -> [String: Any] in
                let change: [String: Any]
                switch entry.change {
                case .set(let credits):
                    change = ["kind": "set", "credits": DashSdkMarshal.decimal(credits)]
                case .added(let credits):
                    change = ["kind": "added", "credits": DashSdkMarshal.decimal(credits)]
                }
                return [
                    "blockHeight": DashSdkMarshal.decimal(entry.blockHeight),
                    "addressType": NSNumber(value: entry.addressType),
                    "hash": DashSdkMarshal.hex(entry.hash),
                    "address": entry.address,
                    "change": change,
                ]
            },
            "compacted": history.compacted.map { entry -> [String: Any] in
                let change: [String: Any]
                switch entry.change {
                case .setFinal(let credits):
                    change = ["kind": "setFinal", "credits": DashSdkMarshal.decimal(credits)]
                case .additions(let total, let additions):
                    change = [
                        "kind": "additions",
                        "total": DashSdkMarshal.decimal(total),
                        "entries": additions.map { addition(blockHeight: $0.blockHeight, credits: $0.credits) },
                    ]
                }
                return [
                    "startBlockHeight": DashSdkMarshal.decimal(entry.startBlockHeight),
                    "endBlockHeight": DashSdkMarshal.decimal(entry.endBlockHeight),
                    "addressType": NSNumber(value: entry.addressType),
                    "hash": DashSdkMarshal.hex(entry.hash),
                    "address": entry.address,
                    "change": change,
                ]
            },
            "provedHeight": DashSdkMarshal.decimal(history.provedHeight),
        ]
    }

    /// `PlatformAddressCreditAddition`.
    static func addition(blockHeight: UInt64, credits: UInt64) -> [String: Any] {
        ["blockHeight": DashSdkMarshal.decimal(blockHeight), "credits": DashSdkMarshal.decimal(credits)]
    }

    /// `PlatformWithdrawalPreflight`.
    static func preflight(_ preflight: Wallet.WithdrawalPreflight) -> [String: Any] {
        [
            "canWithdraw": preflight.canWithdraw,
            "netWithdrawable": DashSdkMarshal.decimal(preflight.netWithdrawable),
            "estimatedFee": DashSdkMarshal.decimal(preflight.estimatedFee),
            "reason": DashSdkMarshal.orNull(preflight.reason),
            "inputCount": DashSdkMarshal.orNull(preflight.inputCount.map { NSNumber(value: $0) }),
            "minWithdrawable": DashSdkMarshal.orNull(preflight.minWithdrawable.map(DashSdkMarshal.decimal)),
            "maxWithdrawable": DashSdkMarshal.orNull(preflight.maxWithdrawable.map(DashSdkMarshal.decimal)),
        ]
    }

    /// `AssetLockRow`: one `PersistentAssetLock`.
    static func assetLockRow(_ row: PersistentAssetLock) -> [String: Any] {
        [
            "outPointHex": row.outPointHex,
            "transactionBytes": DashSdkMarshal.hex(row.transactionBytes),
            "fundingTypeRaw": NSNumber(value: row.fundingTypeRaw),
            "identityIndexRaw": NSNumber(value: row.identityIndexRaw),
            "accountIndexRaw": NSNumber(value: row.accountIndexRaw),
            "amountDuffs": String(row.amountDuffs),
            "statusRaw": NSNumber(value: row.statusRaw),
            "proofBytes": DashSdkMarshal.orNull(row.proofBytes.map(DashSdkMarshal.hex)),
            "recipientPlatformAddressHash": DashSdkMarshal.orNull(
                row.recipientPlatformAddressHash.map(DashSdkMarshal.hex)),
            "recipientPlatformAddressType": DashSdkMarshal.orNull(
                row.recipientPlatformAddressType.map { NSNumber(value: $0) }),
            "recipientIsExternal": DashSdkMarshal.orNull(row.recipientIsExternal),
            "operationId": DashSdkMarshal.orNull(row.operationId.map(DashSdkMarshal.hex)),
            "shieldedRecipientRaw43": DashSdkMarshal.orNull(row.shieldedRecipientRaw43.map(DashSdkMarshal.hex)),
            "identityRecipientId": DashSdkMarshal.orNull(row.identityRecipient.map(DashSdkMarshal.hex)),
            "createdAtMs": millis(row.createdAt),
            "updatedAtMs": millis(row.updatedAt),
        ]
    }

    // MARK: - Post-quantum addresses

    /// `PostQuantumAddress`.
    static func postQuantumAddress(_ address: Wallet.P2pqkhAddress) -> [String: Any] {
        [
            "hash": DashSdkMarshal.hex(address.hash),
            "destination": DashSdkMarshal.hex(address.destination.storageBytes),
            "bech32m": address.bech32m,
        ]
    }

    /// `PostQuantumAddressRecord`.
    static func postQuantumRecord(_ record: Wallet.P2pqkhAddressRecord) -> [String: Any] {
        [
            "address": postQuantumAddress(record.address),
            "accountIndex": NSNumber(value: record.accountIndex),
            "keyClass": NSNumber(value: record.keyClass),
            "keyType": NSNumber(value: record.keyType),
            "addressIndex": NSNumber(value: record.addressIndex),
            "funds": DashSdkMarshal.orNull(record.funds.map { funds -> [String: Any] in
                [
                    "balance": DashSdkMarshal.decimal(funds.balance),
                    "nonce": NSNumber(value: funds.nonce),
                    "asOfHeight": DashSdkMarshal.decimal(funds.asOfHeight),
                ]
            }),
            "isUsed": record.isUsed,
        ]
    }

    /// `PostQuantumBalance`.
    static func postQuantumBalance(_ balance: Wallet.P2pqkhBalance) -> [String: Any] {
        [
            "proven": DashSdkMarshal.decimal(balance.proven),
            "unprovenAddresses": DashSdkMarshal.decimal(balance.unprovenAddresses),
        ]
    }

    /// `NativePostQuantumDiscovery`.
    static func postQuantumDiscovery(_ discovery: P2pqkhDiscovery) -> [String: Any] {
        [
            "end": postQuantumDiscoveryEnd(discovery.end),
            "derived": DashSdkMarshal.decimal(discovery.derived),
            "passes": NSNumber(value: discovery.passes),
            "showsEveryCredit": discovery.showsEveryCredit,
        ]
    }

    /// `PostQuantumDiscoveryEnd`.
    static func postQuantumDiscoveryEnd(_ end: P2pqkhDiscoveryEnd) -> String {
        switch end {
        case .notEnded: "notEnded"
        case .complete: "complete"
        case .networkWithoutAddressType: "networkWithoutAddressType"
        case .unresolved: "unresolved"
        case .passLimit: "passLimit"
        case .stopped: "stopped"
        case .syncClosed: "syncClosed"
        }
    }

    // MARK: - Address queries

    /// `PlatformAddressInfo`.
    static func addressInfo(_ info: PlatformAddressInfo) -> [String: Any] {
        [
            "address": DashSdkMarshal.hex(info.addressBytes),
            "nonce": NSNumber(value: info.nonce),
            "balance": DashSdkMarshal.decimal(info.balance),
        ]
    }

    /// `PlatformAddressInfoEntry`: an address Platform does not have
    /// (`isFound` false) has `null` nonce and balance.
    static func addressInfoEntry(_ info: PlatformAddressInfo) -> [String: Any] {
        [
            "address": DashSdkMarshal.hex(info.addressBytes),
            "found": info.isFound,
            "nonce": info.isFound ? NSNumber(value: info.nonce) : NSNull(),
            "balance": info.isFound ? DashSdkMarshal.decimal(info.balance) : NSNull(),
        ]
    }

    /// `AddressPublicKeyEntry`.
    static func publicKeyEntry(_ entry: AddressPublicKeyEntry) -> [String: Any] {
        [
            "address": DashSdkMarshal.hex(entry.addressBytes),
            "publicKey": DashSdkMarshal.orNull(entry.publicKey.map { key -> [String: Any] in
                ["keyType": NSNumber(value: key.keyTypeRawValue), "data": DashSdkMarshal.hex(key.data)]
            }),
        ]
    }

    /// `AddressTreeElement`.
    static func treeElement(_ element: TrunkStateElement) -> [String: Any] {
        [
            "key": DashSdkMarshal.hex(element.key),
            "nonce": NSNumber(value: element.nonce),
            "balance": DashSdkMarshal.decimal(element.balance),
        ]
    }

    /// `AddressLeafBoundary`.
    static func leafBoundary(_ boundary: LeafBoundary) -> [String: Any] {
        [
            "key": DashSdkMarshal.hex(boundary.key),
            "hash": DashSdkMarshal.hex(boundary.hash),
            "estimatedCount": DashSdkMarshal.decimal(boundary.estimatedCount),
        ]
    }

    /// `AddressTrunkState`.
    static func trunkState(_ state: PlatformTrunkState) -> [String: Any] {
        [
            "checkpointHeight": DashSdkMarshal.decimal(state.checkpointHeight),
            "elements": state.elements.map(treeElement),
            "leafBoundaries": state.leafBoundaries.map(leafBoundary),
        ]
    }

    /// `AddressBranchState`.
    static func branchState(_ state: PlatformBranchState) -> [String: Any] {
        [
            "elements": state.elements.map(treeElement),
            "leafBoundaries": state.leafBoundaries.map(leafBoundary),
        ]
    }

    /// `AddressBlockBalanceChanges[]`.
    static func recentChanges(_ changes: RecentBalanceChanges) -> [[String: Any]] {
        changes.blocks.map { block in
            [
                "blockHeight": DashSdkMarshal.decimal(block.blockHeight),
                "changes": block.changes.map { change -> [String: Any] in
                    let operation: String
                    switch change.operation {
                    case .setCredits: operation = "set"
                    case .addToCredits: operation = "add"
                    }
                    return [
                        "address": DashSdkMarshal.hex(change.addressBytes),
                        "operation": operation,
                        "credits": DashSdkMarshal.decimal(change.operation.credits),
                    ]
                },
            ]
        }
    }

    /// `AddressCompactedBlockRange[]`.
    static func compactedChanges(_ changes: CompactedBalanceChanges) -> [[String: Any]] {
        changes.ranges.map { range in
            [
                "startBlockHeight": DashSdkMarshal.decimal(range.startBlockHeight),
                "endBlockHeight": DashSdkMarshal.decimal(range.endBlockHeight),
                "changes": range.changes.map { change -> [String: Any] in
                    let operation: [String: Any]
                    switch change.operation {
                    case .setCredits(let credits):
                        operation = ["kind": "set", "credits": DashSdkMarshal.decimal(credits)]
                    case .addToCreditsOperations(let entries):
                        operation = [
                            "kind": "add",
                            "entries": entries.map { addition(blockHeight: $0.blockHeight, credits: $0.credits) },
                        ]
                    }
                    return ["address": DashSdkMarshal.hex(change.addressBytes), "operation": operation]
                },
            ]
        }
    }
}
