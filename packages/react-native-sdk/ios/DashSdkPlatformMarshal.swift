import Foundation
import SwiftData

/// The platform area's own argument readers and result converters
/// (`DashSdkPlatformImpl.swift`), beside the shared `DashSdkArguments` and
/// `DashSdkMarshal`. Readers throw a `DashSdkBridgeError` naming the argument,
/// never its value; converters build plain values, with every 64-bit
/// quantity as a decimal string and bytes as lowercase hex.
enum DashSdkPlatformMarshal {
    // MARK: - Arguments

    /// The field `key` of the object argument `args` as a boolean: required.
    /// `args` was read with `DashSdkArguments.object` first, so it is an
    /// object here.
    static func bool(_ args: Any?, _ key: String, _ name: String) throws -> Bool {
        guard let value = try optionalBool(args, key, name) else {
            throw DashSdkBridgeError("\(name).\(key) is required")
        }
        return value
    }

    /// The field `key` of the object argument `args` as a boolean, or `nil`
    /// when it is absent (`undefined` or `null`).
    static func optionalBool(_ args: Any?, _ key: String, _ name: String) throws -> Bool? {
        guard let fields = DashSdkArguments.given(args) as? NSDictionary,
              let value = DashSdkArguments.given(fields[key]) else {
            return nil
        }
        // JavaScript's booleans arrive as the `CFBoolean` kind of `NSNumber`;
        // a number is refused rather than read as one.
        guard let number = value as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(name).\(key) must be a boolean")
        }
        return number.boolValue
    }

    /// Whether the field `key` of the object argument `args` is given (not
    /// `undefined` or `null`), whatever its type.
    static func isGiven(_ args: Any?, _ key: String) -> Bool {
        guard let fields = DashSdkArguments.given(args) as? NSDictionary else { return false }
        return DashSdkArguments.given(fields[key]) != nil
    }

    /// A required array whose elements are all strings.
    static func strings(_ value: Any?, _ name: String) throws -> [String] {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try DashSdkArguments.string(element, "\(name)[\(index)]")
        }
    }

    /// `QuorumMode` by its contract name.
    static func quorumMode(_ text: String, _ name: String) throws -> SDK.QuorumMode {
        switch text {
        case "auto": return .auto
        case "spv": return .spv
        case "trusted": return .trusted
        default: throw DashSdkBridgeError("\(name) must be 'auto', 'spv' or 'trusted'")
        }
    }

    // MARK: - Results

    static func orNull(_ value: Any?) -> Any {
        DashSdkMarshal.orNull(value)
    }

    /// JSON text of an answer the Swift SDK parsed from the native JSON
    /// (`[String: Any]`, `[[String: Any]]`), keys sorted so the text is
    /// stable. `JSONSerialization` reads a whole number into an integer
    /// `NSNumber`, so writing it back keeps a 64-bit integer exact, which a
    /// React Native number would not.
    static func jsonText(_ value: Any) throws -> String {
        guard JSONSerialization.isValidJSONObject(value) else {
            throw DashSdkBridgeError("the Swift SDK's answer cannot be written as JSON")
        }
        let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys, .withoutEscapingSlashes])
        return String(decoding: data, as: UTF8.self)
    }

    static func quorumSource(_ source: SDK.QuorumSource) -> String {
        switch source {
        case .trusted: return "trusted"
        case .spv: return "spv"
        case .custom: return "custom"
        }
    }

    static func protocolVersionInfo(_ info: ProtocolVersionInfo) -> [String: Any] {
        [
            "verifiedVersion": orNull(info.verifiedVersion.map { NSNumber(value: $0) }),
            "effectiveVersion": NSNumber(value: info.effectiveVersion),
            "maximumSupportedVersion": NSNumber(value: info.maximumSupportedVersion),
            "newerProtocolAvailable": info.newerProtocolAvailable,
            "zeroPriceIsFree": orNull(info.zeroPriceIsFree),
        ]
    }

    static func blockTransaction(_ transaction: PlatformBlockTransaction) -> [String: Any] {
        [
            "hash": transaction.hash,
            "code": NSNumber(value: transaction.code),
            "executed": transaction.executed,
            "gasUsed": String(transaction.gasUsed),
            "resultData": transaction.resultData,
            "type": transaction.type,
            "ownerId": orNull(transaction.ownerId),
        ]
    }

    static func block(_ block: PlatformBlock) -> [String: Any] {
        [
            "height": DashSdkMarshal.decimal(block.height),
            "hash": block.hash,
            "timeMs": DashSdkMarshal.decimal(block.timeMs),
            "coreChainLockedHeight": NSNumber(value: block.coreChainLockedHeight),
            "appHash": block.appHash,
            "proposerProTxHash": block.proposerProTxHash,
            "transactions": block.transactions.map(blockTransaction),
        ]
    }

    static func blocks(_ blocks: PlatformBlocks) -> [String: Any] {
        [
            "proved": blocks.proved,
            "blocks": blocks.blocks.map(block),
        ]
    }

    static func ownerTransactions(_ answer: OwnerTransactionsInBlock) -> [String: Any] {
        [
            "proved": answer.proved,
            "height": DashSdkMarshal.decimal(answer.height),
            "transactions": answer.transactions.map(blockTransaction),
        ]
    }

    static func reportedError(_ error: NodeReportedTransitionError?) -> Any {
        guard let error else { return NSNull() }
        return [
            "code": NSNumber(value: error.code),
            "message": error.message,
            "consensusError": orNull(error.consensusError),
        ] as [String: Any]
    }

    static func optionalDecimal(_ value: UInt64?) -> Any {
        orNull(value.map(DashSdkMarshal.decimal))
    }

    static func nodeTransitionStatus(_ status: NodeTransitionStatus) -> [String: Any] {
        let name: String
        switch status.status {
        case .committed: name = "committed"
        case .pending: name = "pending"
        case .unknown: name = "unknown"
        }
        return [
            "proved": status.proved,
            "status": name,
            "height": optionalDecimal(status.height),
            "error": reportedError(status.error),
            "nodeHeight": optionalDecimal(status.nodeHeight),
        ]
    }

    static func transitionStatusByHash(_ status: TransitionStatusByHash) -> [String: Any] {
        let name: String
        switch status.status {
        case .inBlock: name = "inBlock"
        case .committedNotProved: name = "committedNotProved"
        case .committedRefuted: name = "committedRefuted"
        case .pending: name = "pending"
        case .unknown: name = "unknown"
        }
        return [
            "proved": status.proved,
            "status": name,
            "blockHeight": optionalDecimal(status.blockHeight),
            "blockHash": orNull(status.blockHash),
            "blockTimeMs": optionalDecimal(status.blockTimeMs),
            "transaction": orNull(status.transaction.map(blockTransaction)),
            "height": optionalDecimal(status.height),
            "error": reportedError(status.error),
            "nodeHeight": optionalDecimal(status.nodeHeight),
        ]
    }

    static func sdkStatus(_ status: SDKStatus) -> [String: Any] {
        [
            "version": status.version,
            "network": status.network,
            "mode": status.mode,
            "quorumSource": orNull(status.quorumSource),
            "quorumCount": NSNumber(value: status.quorumCount),
        ]
    }

    /// Milliseconds since the Unix epoch, as a decimal string (signed: the
    /// Keychain can hold a date before 1970); `null` for no date, or one no
    /// 64-bit count of milliseconds holds.
    static func milliseconds(_ date: Date?) -> Any {
        guard let date,
              let milliseconds = Int64(exactly: (date.timeIntervalSince1970 * 1000).rounded(.down)) else {
            return NSNull()
        }
        return String(milliseconds)
    }

    static func keychainItem(_ item: KeychainItemSummary) -> [String: Any] {
        [
            "service": item.service,
            "account": item.account,
            "createdAtMs": milliseconds(item.createdAt),
            "modifiedAtMs": milliseconds(item.modifiedAt),
            "accessibleLevel": orNull(item.accessibleLevel),
            "synchronizable": item.synchronizable,
            "label": orNull(item.label),
            "itemDescription": orNull(item.itemDescription),
            "comment": orNull(item.comment),
            "creator": orNull(item.creator),
            "genericMetadata": orNull(item.genericMetadata),
            "genericDataBytes": NSNumber(value: item.genericDataBytes),
        ]
    }

    static func count(_ value: Int) -> String {
        String(value)
    }

    /// The row count of one SwiftData model of the SDK, on every network.
    @MainActor
    static func storageCount<Model: PersistentModel>(_ type: Model.Type, in context: ModelContext) throws -> [String: Any] {
        [
            "model": String(describing: type),
            "count": count(try context.fetchCount(FetchDescriptor<Model>())),
        ]
    }

    static func inMemorySummary(_ summary: InMemoryWalletSummary) -> [String: Any] {
        [
            "identitiesCount": NSNumber(value: summary.identitiesCount),
            "watchedCount": NSNumber(value: summary.watchedCount),
            "lastScannedIndex": NSNumber(value: summary.lastScannedIndex),
            "trackedAssetLocksCount": NSNumber(value: summary.trackedAssetLocksCount),
        ]
    }

    static func platformAddressSyncConfig(
        _ snapshot: PlatformWalletManager.PlatformAddressSyncConfigSnapshot?
    ) -> Any {
        guard let snapshot else { return NSNull() }
        return [
            "intervalSeconds": DashSdkMarshal.decimal(snapshot.intervalSeconds),
            "watchListSize": NSNumber(value: snapshot.watchListSize),
            "lastEventUnixSeconds": DashSdkMarshal.decimal(snapshot.lastEventUnixSeconds),
        ] as [String: Any]
    }

    static func identitySyncConfig(_ snapshot: PlatformWalletManager.IdentitySyncConfigSnapshot?) -> Any {
        guard let snapshot else { return NSNull() }
        return [
            "intervalSeconds": DashSdkMarshal.decimal(snapshot.intervalSeconds),
            "queueDepth": NSNumber(value: snapshot.queueDepth),
        ] as [String: Any]
    }

    static func coreWalletState(_ snapshot: PlatformWalletManager.CoreWalletStateSnapshot?) -> Any {
        guard let snapshot else { return NSNull() }
        return [
            "syncedHeight": NSNumber(value: snapshot.syncedHeight),
            "lastProcessedHeight": NSNumber(value: snapshot.lastProcessedHeight),
        ] as [String: Any]
    }

    static func identityWalletState(_ snapshot: PlatformWalletManager.IdentityWalletStateSnapshot?) -> Any {
        guard let snapshot else { return NSNull() }
        return [
            "lastScannedIndex": NSNumber(value: snapshot.lastScannedIndex),
            "scanPending": snapshot.scanPending,
        ] as [String: Any]
    }

    static func platformAddressProviderState(
        _ snapshot: PlatformWalletManager.PlatformAddressProviderStateSnapshot?
    ) -> Any {
        guard let snapshot else { return NSNull() }
        return [
            "initialized": snapshot.initialized,
            "accountsWatched": NSNumber(value: snapshot.accountsWatched),
            "foundCount": NSNumber(value: snapshot.foundCount),
            "knownBalancesCount": NSNumber(value: snapshot.knownBalancesCount),
            "watermarkHeight": NSNumber(value: snapshot.watermarkHeight),
        ] as [String: Any]
    }

    /// `TrackedAssetLockSnapshot`; the SDK's wire-order txid is written in
    /// display order (`DashSdkMarshal.displayHex`).
    static func trackedAssetLock(_ lock: PlatformWalletManager.TrackedAssetLockSnapshot) -> [String: Any] {
        [
            "outpointTxid": DashSdkMarshal.displayHex(lock.outpointTxid),
            "outpointVout": NSNumber(value: lock.outpointVout),
            "lockType": NSNumber(value: lock.lockType),
            "status": NSNumber(value: lock.status),
            "registrationIndex": NSNumber(value: lock.registrationIndex),
            "instantLockPresent": lock.instantLockPresent,
            "chainLockHeight": NSNumber(value: lock.chainLockHeight),
            "identityRecipient": orNull(lock.identityRecipient.map(DashSdkMarshal.hex)),
            "identityRecipientUnassigned": lock.identityRecipientUnassigned,
        ]
    }

    static func walletIdentityRow(_ row: PlatformWalletManager.WalletIdentityRow) -> [String: Any] {
        [
            "registrationIndex": NSNumber(value: row.registrationIndex),
            "identityId": DashSdkMarshal.hex(row.identityId),
        ]
    }
}
