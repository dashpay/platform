import CoreFoundation
import Foundation

/// The sync area's argument readers, for the values `DashSdkArguments` has
/// no reader for: booleans and lists of strings inside an object argument,
/// strings the Swift SDK passes on as C strings, and the area's enums. Same
/// rules as `DashSdkArguments`: a refusal is a `bridge` error naming the
/// argument and field, never the value.
enum DashSdkSyncArguments {
    /// The fields of an object argument: an `NSDictionary`, required.
    static func fields(_ value: Any?, _ name: String) throws -> NSDictionary {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let fields = given as? NSDictionary else {
            throw DashSdkBridgeError("\(name) must be an object")
        }
        return fields
    }

    /// A required boolean: JavaScript's `true` or `false`, not a number.
    static func bool(_ value: Any?, _ name: String) throws -> Bool {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let number = given as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(name) must be a boolean")
        }
        return number.boolValue
    }

    /// A required array whose elements are all strings the Swift SDK passes
    /// on as C strings (see `cString`).
    static func strings(_ value: Any?, _ name: String) throws -> [String] {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            let elementName = "\(name)[\(index)]"
            return try cString(try DashSdkArguments.string(element, elementName), elementName)
        }
    }

    /// A string the Swift SDK passes on to Rust as a C string, which ends at
    /// the first NUL character: one that contains a NUL would reach Rust cut
    /// short, as another value than the one given, so it is refused.
    static func cString(_ text: String, _ name: String) throws -> String {
        if text.utf8.contains(0) {
            throw DashSdkBridgeError("\(name) must not contain a NUL character")
        }
        return text
    }

    /// `cString` for an optional string; `nil` (omitted) passes.
    static func cString(_ text: String?, _ name: String) throws -> String? {
        try text.map { (given: String) in try cString(given, name) }
    }

    /// `MasternodeWithdrawalSigningKey` from its contract name.
    static func signingKey(_ text: String, _ name: String) throws -> MasternodeWithdrawalSigningKey {
        switch text {
        case "owner": return .owner
        case "transfer": return .transfer
        default: throw DashSdkBridgeError("\(name) must be 'owner' or 'transfer'")
        }
    }

    /// `MasternodeKeyRole` from its contract name
    /// (`DashSdkSyncMarshal.keyRoleName`). A name this version does not know
    /// is refused here; which roles a call takes is Rust's to say.
    static func keyRole(_ text: String, _ name: String) throws -> MasternodeKeyRole {
        guard let role = MasternodeKeyRole.allCases.first(where: { DashSdkSyncMarshal.keyRoleName($0) == text })
        else {
            let names = MasternodeKeyRole.allCases.map { "'\(DashSdkSyncMarshal.keyRoleName($0))'" }
            throw DashSdkBridgeError("\(name) must be one of \(names.joined(separator: ", "))")
        }
        return role
    }

    /// A required array of `MasternodeKeyRole` names, as the set the Swift
    /// SDK takes.
    static func keyRoles(_ value: Any?, _ name: String) throws -> Set<MasternodeKeyRole> {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        var roles = Set<MasternodeKeyRole>()
        for (index, element) in elements.enumerated() {
            let elementName = "\(name)[\(index)]"
            roles.insert(try keyRole(try DashSdkArguments.string(element, elementName), elementName))
        }
        return roles
    }
}

/// The Swift SDK's sync, ban list and masternode values as the plain shapes
/// of `src/NativeDashSdkSync.ts`. Every field is copied; nothing is renamed,
/// filtered or defaulted.
enum DashSdkSyncMarshal {
    /// `SpvSyncState`.
    static func spvState(_ state: PlatformSpvSyncState) -> String {
        switch state {
        case .waitForEvents: return "waitForEvents"
        case .waitingForConnections: return "waitingForConnections"
        case .syncing: return "syncing"
        case .synced: return "synced"
        case .error: return "error"
        }
    }

    /// `NativeSpvSubProgress`, or `NSNull` for a part not reported.
    static func subProgress(_ progress: PlatformSpvSubProgress?) -> Any {
        guard let progress else { return NSNull() }
        return [
            "state": spvState(progress.state),
            "currentHeight": NSNumber(value: progress.currentHeight),
            "targetHeight": NSNumber(value: progress.targetHeight),
            "percentage": NSNumber(value: progress.percentage),
        ] as [String: Any]
    }

    /// `NativeSpvSyncProgress`.
    static func spvProgress(_ progress: PlatformSpvSyncProgress) -> [String: Any] {
        [
            "overallState": spvState(progress.overallState),
            "overallPercentage": NSNumber(value: progress.overallPercentage),
            "headers": subProgress(progress.headers),
            "filterHeaders": subProgress(progress.filterHeaders),
            "filters": subProgress(progress.filters),
            "masternodes": subProgress(progress.masternodes),
        ]
    }

    /// Whole seconds since the Unix epoch as a decimal string, or `NSNull`
    /// for `nil`. The SDK builds these dates from whole seconds.
    static func unixSeconds(_ date: Date?) -> Any {
        guard let date, let seconds = UInt64(exactly: date.timeIntervalSince1970.rounded()) else {
            return NSNull()
        }
        return DashSdkMarshal.decimal(seconds)
    }

    /// Milliseconds since the Unix epoch as a decimal string, or `NSNull`
    /// for `nil`. The SDK builds these dates from whole milliseconds.
    static func unixMilliseconds(_ date: Date?) -> Any {
        guard let date, let milliseconds = UInt64(exactly: (date.timeIntervalSince1970 * 1000).rounded()) else {
            return NSNull()
        }
        return DashSdkMarshal.decimal(milliseconds)
    }

    /// `NativeAddressBanInfo`.
    static func banInfo(_ info: PlatformWalletManager.AddressBanInfo) -> [String: Any] {
        [
            "address": info.address,
            "banned": info.banned,
            "banCount": NSNumber(value: info.banCount),
            "bannedUntilMs": unixMilliseconds(info.bannedUntil),
            "reason": DashSdkMarshal.orNull(info.reason),
        ]
    }

    /// `NativePlatformAddressWalletSyncResult`.
    static func walletSyncResult(_ result: PlatformAddressWalletSyncResult) -> [String: Any] {
        [
            "walletId": DashSdkMarshal.hex(result.walletId),
            "success": result.success,
            "foundCount": NSNumber(value: result.foundCount),
            "absentCount": NSNumber(value: result.absentCount),
            "checkpointHeight": DashSdkMarshal.decimal(result.checkpointHeight),
            "newSyncHeight": DashSdkMarshal.decimal(result.newSyncHeight),
            "newSyncTimestamp": DashSdkMarshal.decimal(result.newSyncTimestamp),
            "lastKnownRecentBlock": DashSdkMarshal.decimal(result.lastKnownRecentBlock),
            "errorMessage": DashSdkMarshal.orNull(result.errorMessage),
        ]
    }

    /// `NativePlatformAddressSyncEvent`.
    static func platformAddressSyncEvent(_ event: PlatformAddressSyncEvent) -> [String: Any] {
        [
            "syncUnixSeconds": DashSdkMarshal.decimal(event.syncUnixSeconds),
            "passId": DashSdkMarshal.decimal(event.passId),
            "walletResults": event.walletResults.map(walletSyncResult),
        ]
    }

    /// `MasternodeSource`.
    static func masternodeSource(_ source: MasternodeSource) -> String {
        switch source {
        case .wallet: return "wallet"
        case .tracked: return "tracked"
        }
    }

    /// `NativeMasternode`. `proTxHash` keeps the wire order the voting and
    /// withdrawal calls take; `collateralTxid` is a Core txid, written in
    /// display order (`DashSdkMarshal.displayHex`).
    static func masternode(_ node: PlatformMasternode) -> [String: Any] {
        [
            "proTxHash": DashSdkMarshal.hex(node.proTxHash),
            "hasRegistration": node.hasRegistration,
            "registrationHeight": NSNumber(value: node.registrationHeight),
            "orderIndex": NSNumber(value: node.orderIndex),
            "typeIndex": NSNumber(value: node.typeIndex),
            "isEvonode": node.isEvonode,
            "revoked": node.revoked,
            "revocationReason": NSNumber(value: node.revocationReason),
            "status": NSNumber(value: node.status),
            "txCount": NSNumber(value: node.txCount),
            "collateralTxid": DashSdkMarshal.orNull(node.collateralTxid.map(DashSdkMarshal.displayHex)),
            "collateralVout": NSNumber(value: node.collateralVout),
            "ownerKeyHash": DashSdkMarshal.orNull(node.ownerKeyHash.map(DashSdkMarshal.hex)),
            "votingKeyHash": DashSdkMarshal.orNull(node.votingKeyHash.map(DashSdkMarshal.hex)),
            "serviceAddress": DashSdkMarshal.orNull(node.serviceAddress),
            "platformHTTPPort": DashSdkMarshal.orNull(node.platformHTTPPort.map { NSNumber(value: $0) }),
            "ownerAddress": DashSdkMarshal.orNull(node.ownerAddress),
            "votingAddress": DashSdkMarshal.orNull(node.votingAddress),
            "operatorPublicKey": DashSdkMarshal.orNull(node.operatorPublicKey.map(DashSdkMarshal.hex)),
            "platformNodeId": DashSdkMarshal.orNull(node.platformNodeId.map(DashSdkMarshal.hex)),
            "payoutAddress": DashSdkMarshal.orNull(node.payoutAddress),
            "operatorPseudoAddress": DashSdkMarshal.orNull(node.operatorPseudoAddress),
            "platformNodeAddress": DashSdkMarshal.orNull(node.platformNodeAddress),
            "operatorInWallet": node.operatorInWallet,
            "operatorAccountType": NSNumber(value: node.operatorAccountType),
            "operatorKeyIndex": NSNumber(value: node.operatorKeyIndex),
            "platformInWallet": node.platformInWallet,
            "platformAccountType": NSNumber(value: node.platformAccountType),
            "platformKeyIndex": NSNumber(value: node.platformKeyIndex),
            "platformOwnershipChecked": node.platformOwnershipChecked,
            "source": masternodeSource(node.source),
            "label": DashSdkMarshal.orNull(node.label),
        ]
    }

    /// `NativeMasternodeWithdrawalKeys`.
    static func withdrawalKeys(_ keys: MasternodeWithdrawalKeys) -> [String: Any] {
        [
            "ownerKeyIndex": DashSdkMarshal.orNull(keys.ownerKeyIndex.map { NSNumber(value: $0) }),
            "transferKeyInWallet": keys.transferKeyInWallet,
            "payoutAddress": DashSdkMarshal.orNull(keys.payoutAddress),
            "canWithdraw": keys.canWithdraw,
            "canChooseDestination": keys.canChooseDestination,
            "preferredSigningKey": DashSdkMarshal.orNull(keys.preferredSigningKey.map(signingKeyName)),
        ]
    }

    /// The `MasternodeWithdrawalSigningKey` name `masternodeWithdraw` reads back.
    static func signingKeyName(_ key: MasternodeWithdrawalSigningKey) -> String {
        switch key {
        case .owner: return "owner"
        case .transfer: return "transfer"
        }
    }

    // MARK: - Tracked masternodes

    /// `MasternodeKeyRole`, the name `DashSdkSyncArguments.keyRole` reads back.
    static func keyRoleName(_ role: MasternodeKeyRole) -> String {
        switch role {
        case .owner: return "owner"
        case .voting: return "voting"
        case .operator: return "operator"
        case .platformNode: return "platformNode"
        case .ownerPayout: return "ownerPayout"
        case .operatorPayout: return "operatorPayout"
        }
    }

    /// `MasternodeLocatorMatchKind`.
    static func matchKind(_ kind: MasternodeLocatorMatchKind) -> String {
        switch kind {
        case .proTxHash: return "proTxHash"
        case .serviceAddress: return "serviceAddress"
        case .key: return "key"
        }
    }

    /// `MasternodePlatformLookup`.
    static func platformLookup(_ lookup: MasternodePlatformLookup) -> String {
        switch lookup {
        case .notNeeded: return "notNeeded"
        case .notRequested: return "notRequested"
        case .done: return "done"
        case .unavailable: return "unavailable"
        }
    }

    /// `MasternodeKeyVerification`.
    static func keyVerification(_ verification: MasternodeKeyVerification) -> String {
        switch verification {
        case .matches: return "matches"
        case .doesNotMatch: return "doesNotMatch"
        case .unverifiable: return "unverifiable"
        }
    }

    /// `NativeMasternodeLocateMatch`. `proTxHash` keeps the wire order the
    /// tracking calls take, as `masternode` writes it.
    static func locateMatch(_ match: MasternodeLocateMatch) -> [String: Any] {
        [
            "proTxHash": DashSdkMarshal.hex(match.proTxHash),
            "serviceAddress": DashSdkMarshal.orNull(match.serviceAddress),
            "platformHTTPPort": DashSdkMarshal.orNull(match.platformHTTPPort.map { NSNumber(value: $0) }),
            "operatorPublicKey": DashSdkMarshal.hex(match.operatorPublicKey),
            "votingKeyId": DashSdkMarshal.hex(match.votingKeyId),
            "platformNodeId": DashSdkMarshal.orNull(match.platformNodeId.map(DashSdkMarshal.hex)),
            "isValid": match.isValid,
            "isEvonode": match.isEvonode,
            "matchedBy": matchKind(match.matchedBy),
            "matchedKeys": match.matchedKeys.map(keyRoleName),
            "inWalletId": DashSdkMarshal.orNull(match.inWalletId.map(DashSdkMarshal.hex)),
            "alreadyTracked": match.alreadyTracked,
        ]
    }

    /// `NativeMasternodeLocateResult`.
    static func locateResult(_ result: MasternodeLocateResult) -> [String: Any] {
        [
            "matches": result.matches.map(locateMatch),
            "platformLookup": platformLookup(result.platformLookup),
            "platformError": DashSdkMarshal.orNull(result.platformError),
        ]
    }

    /// `NativeMasternodeCapabilities`.
    static func capabilities(_ capabilities: MasternodeCapabilities) -> [String: Any] {
        [
            "canWithdraw": capabilities.canWithdraw,
            "canVote": capabilities.canVote,
            "canUpdateService": capabilities.canUpdateService,
            "identifiesPlatformNode": capabilities.identifiesPlatformNode,
        ]
    }
}
