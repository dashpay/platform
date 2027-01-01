import Foundation

/// The wallet area's conversions: its arguments into the Swift SDK's types,
/// and the SDK's results and stored rows into the plain shapes of
/// `src/wallet.ts`. Every field is copied; nothing is renamed beyond the
/// shape's names, filtered, sorted or defaulted. A secret (a private key) is
/// copied only where the call's contract returns it.
enum DashSdkWalletMarshal {
    // MARK: - Input

    /// `ProviderKeyKind`.
    static func providerKeyKind(_ text: String, _ name: String) throws -> ManagedPlatformWallet.ProviderKeyKind {
        switch text {
        case "operatorBLS": return .operatorBLS
        case "platformNodeEdDSA": return .platformNodeEdDSA
        case "votingECDSA": return .votingECDSA
        case "ownerECDSA": return .ownerECDSA
        default:
            throw DashSdkBridgeError(
                "\(name) must be \"operatorBLS\", \"platformNodeEdDSA\", \"votingECDSA\" or \"ownerECDSA\"")
        }
    }

    /// `CoreAccountType`.
    static func coreAccountType(_ text: String, _ name: String) throws -> CoreTransactionBuilder.AccountType {
        switch text {
        case "bip44": return .bip44
        case "bip32": return .bip32
        case "coinJoin": return .coinJoin
        case "allSpendable": return .allSpendable
        default:
            throw DashSdkBridgeError("\(name) must be \"bip44\", \"bip32\", \"coinJoin\" or \"allSpendable\"")
        }
    }

    /// A key type number the Swift SDK names (`KeyType`).
    static func keyType(_ value: UInt32, _ name: String) throws -> KeyType {
        guard let raw = UInt8(exactly: value), let type = KeyType(rawValue: raw) else {
            throw DashSdkBridgeError("\(name) is not a key type this version of the Swift SDK names")
        }
        return type
    }

    /// The fields of an object argument `DashSdkArguments.object` already
    /// accepted, for the arrays and booleans `DashSdkObject` does not read.
    private static func fields(_ value: Any?, _ name: String) throws -> NSDictionary {
        guard let fields = DashSdkArguments.given(value) as? NSDictionary else {
            throw DashSdkBridgeError("\(name) must be an object")
        }
        return fields
    }

    /// The required boolean `key` of the object argument `value`.
    static func bool(_ value: Any?, _ name: String, _ key: String) throws -> Bool {
        guard let field = DashSdkArguments.given(try fields(value, name)[key]) else {
            throw DashSdkBridgeError("\(name).\(key) is required")
        }
        // A JavaScript boolean is an `NSNumber` of the boolean type.
        guard let number = field as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            throw DashSdkBridgeError("\(name).\(key) must be a boolean")
        }
        return number.boolValue
    }

    /// The optional array of strings `key` of the object argument `value`.
    static func optionalStrings(_ value: Any?, _ name: String, _ key: String) throws -> [String]? {
        guard let field = DashSdkArguments.given(try fields(value, name)[key]) else { return nil }
        guard let elements = field as? NSArray else {
            throw DashSdkBridgeError("\(name).\(key) must be an array")
        }
        return try elements.enumerated().map { index, element in
            try DashSdkArguments.string(element, "\(name).\(key)[\(index)]")
        }
    }

    /// The array argument `value`, each element a txid in display order, as
    /// the wire-order bytes the stored rows are keyed by
    /// (`DashSdkArguments.txid`).
    static func txidList(_ value: Any?, _ name: String) throws -> [Data] {
        guard let given = DashSdkArguments.given(value) else {
            throw DashSdkBridgeError("\(name) is required")
        }
        guard let elements = given as? NSArray else {
            throw DashSdkBridgeError("\(name) must be an array")
        }
        return try elements.enumerated().map { index, element in
            let path = "\(name)[\(index)]"
            return try DashSdkArguments.txid(try DashSdkArguments.string(element, path), path)
        }
    }

    /// The `recipients` of `SendCoreTransactionArgs`: each an address and a
    /// decimal amount of duffs.
    static func recipients(_ value: Any?, _ name: String) throws -> [(address: String, amount: UInt64)] {
        guard let field = DashSdkArguments.given(try fields(value, name)["recipients"]) else {
            throw DashSdkBridgeError("\(name).recipients is required")
        }
        guard let elements = field as? NSArray else {
            throw DashSdkBridgeError("\(name).recipients must be an array")
        }
        return try elements.enumerated().map { index, element in
            let recipient = try DashSdkArguments.object(element, "\(name).recipients[\(index)]")
            return (address: try recipient.string("address"), amount: try recipient.uint64("amount"))
        }
    }

    // MARK: - Output

    static func millis(_ date: Date) -> String {
        String(Int64((date.timeIntervalSince1970 * 1000).rounded(.down)))
    }

    /// Hex of `data`, or `null` when it is empty.
    static func nonEmptyHex(_ data: Data?) -> Any {
        guard let data, !data.isEmpty else { return NSNull() }
        return DashSdkMarshal.hex(data)
    }

    /// An account's identity id, or `null` when it has none: the Swift SDK
    /// stores 32 zero bytes for such an account.
    static func idOrNull(_ id: Data) -> Any {
        id.contains { $0 != 0 } ? DashSdkMarshal.hex(id) : NSNull()
    }

    static func keychainMetadata(_ metadata: WalletKeychainMetadata) -> [String: Any] {
        [
            "name": DashSdkMarshal.orNull(metadata.name),
            "description": DashSdkMarshal.orNull(metadata.walletDescription),
            "networks": DashSdkMarshal.orNull(metadata.networks),
            "birthHeight": DashSdkMarshal.orNull(metadata.birthHeight.map { NSNumber(value: $0) }),
        ]
    }

    static func storedWallet(_ row: PersistentWallet) -> [String: Any] {
        [
            "walletId": DashSdkMarshal.hex(row.walletId),
            "walletGroupId": nonEmptyHex(row.walletGroupId),
            "networkRaw": DashSdkMarshal.orNull(row.networkRaw.map { NSNumber(value: $0) }),
            "name": DashSdkMarshal.orNull(row.name),
            "description": DashSdkMarshal.orNull(row.walletDescription),
            "birthHeight": NSNumber(value: row.birthHeight),
            "syncedHeight": NSNumber(value: row.syncedHeight),
            "lastSynced": DashSdkMarshal.decimal(row.lastSynced),
            "isImported": row.isImported,
            "createdAtMs": millis(row.createdAt),
            "lastUpdatedMs": millis(row.lastUpdated),
        ]
    }

    static func accountKey(_ row: PersistentAccount) -> [String: Any] {
        [
            "accountType": NSNumber(value: row.accountType),
            "accountIndex": NSNumber(value: row.accountIndex),
            "standardTag": NSNumber(value: row.standardTag),
            "registrationIndex": NSNumber(value: row.registrationIndex),
            "keyClass": NSNumber(value: row.keyClass),
            "userIdentityId": idOrNull(row.userIdentityId),
            "friendIdentityId": idOrNull(row.friendIdentityId),
        ]
    }

    static func storedAccount(_ row: PersistentAccount) -> [String: Any] {
        accountKey(row).merging([
            "accountTypeName": row.accountTypeName,
            "balanceConfirmed": DashSdkMarshal.decimal(row.balanceConfirmed),
            "balanceUnconfirmed": DashSdkMarshal.decimal(row.balanceUnconfirmed),
            "externalHighestUsed": NSNumber(value: row.externalHighestUsed),
            "internalHighestUsed": NSNumber(value: row.internalHighestUsed),
            "extendedPublicKeyBytes": nonEmptyHex(row.accountExtendedPubKeyBytes),
            "createdAtMs": millis(row.createdAt),
            "lastUpdatedMs": millis(row.lastUpdated),
        ]) { first, _ in first }
    }

    static func storedCoreAddress(_ row: PersistentCoreAddress, account: PersistentAccount) -> [String: Any] {
        [
            "address": row.address,
            "account": accountKey(account),
            "publicKey": nonEmptyHex(row.publicKey),
            "keyType": NSNumber(value: row.keyType),
            "poolTypeTag": NSNumber(value: row.poolTypeTag),
            "addressIndex": NSNumber(value: row.addressIndex),
            "derivationPath": row.derivationPath,
            "isUsed": row.isUsed,
            "firstSeenHeight": NSNumber(value: row.firstSeenHeight),
            "lastSeenHeight": NSNumber(value: row.lastSeenHeight),
            "balance": DashSdkMarshal.decimal(row.balance),
            "createdAtMs": millis(row.createdAt),
            "lastUpdatedMs": millis(row.lastUpdated),
        ]
    }

    /// `StoredTxo` from a `PersistentTxo` row. The row stores its txids and
    /// its 36-byte outpoint in wire order; they are written in display order
    /// (`DashSdkMarshal.displayHex`), as explorers show them, and the
    /// outpoint as `<txid>:<vout>` (`DashSdkMarshal.outPointHex`).
    static func storedTxo(_ row: PersistentTxo) throws -> [String: Any] {
        [
            "outPointHex": try DashSdkMarshal.outPointHex(row.outpoint, "outpoint"),
            "txid": DashSdkMarshal.displayHexOrNull(row.txid),
            "vout": NSNumber(value: row.vout),
            "amount": DashSdkMarshal.decimal(row.amount),
            "address": row.address,
            "height": NSNumber(value: row.height),
            "isCoinbase": row.isCoinbase,
            "isConfirmed": row.isConfirmed,
            "isInstantLocked": row.isInstantLocked,
            "isLocked": row.isLocked,
            "isSpent": row.isSpent,
            "spendingTxid": DashSdkMarshal.displayHexOrNull(row.spendingTransaction?.txid),
            "createdAtMs": millis(row.createdAt),
            "lastUpdatedMs": millis(row.lastUpdated),
        ]
    }

    /// `StoredTransaction` from one wallet's `WalletTransaction`: the shared
    /// fields from its `PersistentTransaction` row (`entry.record`), and
    /// `direction`, `netAmount` (signed) and `fee` from that wallet's own
    /// accounting, each `null` when the `WalletTransaction` has none. The txid
    /// and block hash are stored in wire order and written in display order
    /// (`DashSdkMarshal.displayHex`).
    static func storedTransaction(_ entry: WalletTransaction) -> [String: Any] {
        let row = entry.record
        return [
            "txid": DashSdkMarshal.displayHex(row.txid),
            "transactionData": DashSdkMarshal.hex(row.transactionData),
            "context": NSNumber(value: row.context),
            "blockHeight": NSNumber(value: row.blockHeight),
            "blockHash": DashSdkMarshal.displayHexOrNull(row.blockHash),
            "blockTimestamp": NSNumber(value: row.blockTimestamp),
            "blockPosition": row.hasBlockPosition ? NSNumber(value: row.blockPosition) : NSNull(),
            "direction": DashSdkMarshal.orNull(entry.direction.map { NSNumber(value: $0) }),
            "transactionType": row.transactionType,
            "transactionTypeKind": NSNumber(value: row.transactionTypeKind),
            "netAmount": DashSdkMarshal.orNull(entry.netAmount.map { String($0) }),
            "fee": DashSdkMarshal.orNull(entry.fee.map(DashSdkMarshal.decimal)),
            "label": row.label,
            "firstSeen": DashSdkMarshal.decimal(row.firstSeen),
            "createdAtMs": millis(row.createdAt),
            "lastUpdatedMs": millis(row.lastUpdated),
        ]
    }

    static func storedIdentityKey(_ row: PersistentPublicKey, identity: PersistentIdentity) -> [String: Any] {
        [
            "identityId": DashSdkMarshal.hex(identity.identityId),
            "identityIndex": NSNumber(value: identity.identityIndex),
            "keyId": NSNumber(value: row.keyId),
            "purpose": row.purpose,
            "securityLevel": row.securityLevel,
            "keyType": row.keyType,
            "publicKeyData": DashSdkMarshal.hex(row.publicKeyData),
            "readOnly": row.readOnly,
            "disabledAt": DashSdkMarshal.orNull(row.disabledAt.map { String($0) }),
            "hasPrivateKeyIdentifier": row.privateKeyKeychainIdentifier != nil,
        ]
    }

    static func accountBalance(_ balance: PlatformWalletManager.AccountBalance) -> [String: Any] {
        [
            "typeTag": NSNumber(value: balance.typeTag),
            "standardTag": NSNumber(value: balance.standardTag),
            "index": NSNumber(value: balance.index),
            "registrationIndex": NSNumber(value: balance.registrationIndex),
            "keyClass": NSNumber(value: balance.keyClass),
            "userIdentityId": DashSdkMarshal.hex(balance.userIdentityId),
            "friendIdentityId": DashSdkMarshal.hex(balance.friendIdentityId),
            "confirmed": DashSdkMarshal.decimal(balance.confirmed),
            "unconfirmed": DashSdkMarshal.decimal(balance.unconfirmed),
            "immature": DashSdkMarshal.decimal(balance.immature),
            "locked": DashSdkMarshal.decimal(balance.locked),
            "keysUsed": NSNumber(value: balance.keysUsed),
            "keysTotal": NSNumber(value: balance.keysTotal),
        ]
    }

    static func walletBalance(_ balance: ManagedPlatformWallet.WalletBalance) -> [String: Any] {
        [
            "confirmed": DashSdkMarshal.decimal(balance.spendable),
            "unconfirmed": DashSdkMarshal.decimal(balance.unconfirmed),
            "immature": DashSdkMarshal.decimal(balance.immature),
            "locked": DashSdkMarshal.decimal(balance.locked),
        ]
    }

    static func unlockStatus(_ status: DashPayUnlockStatus) -> [String: Any] {
        [
            "pendingAccountBuilds": NSNumber(value: status.pendingAccountBuilds),
            "seedMismatch": status.seedMismatch,
            "draining": status.draining,
        ]
    }

    static func providerKey(_ key: ManagedPlatformWallet.ProviderDerivedKey) -> [String: Any] {
        [
            "index": NSNumber(value: key.index),
            "publicKey": key.publicKeyHex,
            "legacyPublicKey": DashSdkMarshal.orNull(key.legacyPublicKeyHex),
            "nodeId": DashSdkMarshal.orNull(key.nodeIdHex),
            "privateKey": DashSdkMarshal.orNull(key.privateKeyHex),
            "address": DashSdkMarshal.orNull(key.address),
            "privateKeyWif": DashSdkMarshal.orNull(key.privateKeyWIF),
        ]
    }

    static func delivery(_ delivery: PlatformPaymentDelivery) -> String {
        switch delivery {
        case .notSent: return "notSent"
        case .maybeSent: return "maybeSent"
        case .lockHeld: return "lockHeld"
        }
    }

    static func sendOutcome(_ outcome: CoreTransactionBroadcastOutcome) -> [String: Any] {
        switch outcome {
        case .accepted(let txid):
            return ["kind": "accepted", "txid": txid]
        case .rejected(let txid, let reason, let payment):
            return refusal("rejected", txid, reason, payment)
        case .unknown(let txid, let reason, let payment):
            return refusal("unknown", txid, reason, payment)
        }
    }

    private static func refusal(
        _ kind: String, _ txid: String, _ reason: String, _ payment: PlatformPaymentClass?
    ) -> [String: Any] {
        [
            "kind": kind,
            "txid": txid,
            "reason": reason,
            "delivery": DashSdkMarshal.orNull(payment.map { delivery($0.delivery) }),
            "retryable": DashSdkMarshal.orNull(payment.map(\.isRetryable)),
        ]
    }

    static func faucetOutcome(_ outcome: TestnetFaucetOutcome) -> [String: Any] {
        switch outcome {
        case .sent(let txid, let amount):
            return ["kind": "sent", "txid": txid, "amount": NSNumber(value: amount)]
        case .rateLimited(let message):
            return ["kind": "rateLimited", "message": message]
        case .failed(let reason):
            return ["kind": "failed", "reason": reason]
        }
    }

    /// `IdentityKeyAtSlot`: the public half of `DerivedIdentityKey`; its private key is not copied.
    static func derivedIdentityKey(_ key: ManagedPlatformWallet.DerivedIdentityKey) -> [String: Any] {
        [
            "keyType": NSNumber(value: key.keyType.rawValue),
            "identityIndex": NSNumber(value: key.identityIndex),
            "keyIndex": NSNumber(value: key.keyIndex),
            "derivationPath": key.derivationPath,
            "publicKeyData": DashSdkMarshal.hex(key.publicKeyData),
            "publicKeyHash": DashSdkMarshal.hex(key.publicKeyHash),
        ]
    }

    // MARK: - Pending operations

    /// The length of `PendingOperation.id`.
    static let operationIdLength = 16

    /// `AbandonPendingOperationArgs`: both fields are required.
    static func abandonPendingOperation(_ args: Any?) throws -> (operationId: Data, acknowledged: Bool) {
        let given = try DashSdkArguments.object(args, "args")
        let operationId = try DashSdkArguments.bytes(
            try given.string("operationId"), length: operationIdLength, "args.operationId")
        guard let acknowledged = try given.optionalBoolean("acknowledgePossibleExecution") else {
            throw DashSdkBridgeError("args.acknowledgePossibleExecution is required")
        }
        return (operationId, acknowledged)
    }

    static func pendingOperationStoreStatus(_ status: PendingOperationStoreStatus) -> String {
        switch status {
        case .inMemory: return "inMemory"
        case .file: return "file"
        case .modelContainer: return "database"
        }
    }

    /// `PendingOperation`, also of the `pendingOperationResolved` event.
    static func pendingOperation(_ operation: PendingOperation) -> [String: Any] {
        [
            "id": DashSdkMarshal.hex(operation.id),
            "walletId": DashSdkMarshal.hex(operation.walletId),
            "kind": pendingOperationKind(operation.kind),
            "status": pendingOperationStatus(operation.status),
            "isOpen": operation.isOpen,
            "outcomeApplied": operation.outcomeApplied,
            "isStalled": operation.isStalled,
            "canAbandon": operation.canAbandon,
            "createdAtUnixSeconds": DashSdkSyncMarshal.unixSeconds(operation.createdAt),
            "lastAttemptAtUnixSeconds": DashSdkSyncMarshal.unixSeconds(operation.lastAttemptAt),
            "closedAtUnixSeconds": DashSdkSyncMarshal.unixSeconds(operation.closedAt),
            "rebroadcasts": NSNumber(value: operation.rebroadcasts),
        ]
    }

    private static func pendingOperationKind(_ kind: PendingOperationKind) -> [String: Any] {
        switch kind {
        case .identityTopUpFromAddresses(let identityId):
            return ["kind": "identityTopUpFromAddresses", "identityId": DashSdkMarshal.hex(identityId)]
        case .identityCreditWithdrawal(let identityId):
            return ["kind": "identityCreditWithdrawal", "identityId": DashSdkMarshal.hex(identityId)]
        case .identityCreditTransfer(let identityId, let recipientId):
            return [
                "kind": "identityCreditTransfer",
                "identityId": DashSdkMarshal.hex(identityId),
                "recipientId": DashSdkMarshal.hex(recipientId),
            ]
        case .identityCreditTransferToAddresses(let identityId):
            return ["kind": "identityCreditTransferToAddresses", "identityId": DashSdkMarshal.hex(identityId)]
        case .platformAddressTransfer:
            return ["kind": "platformAddressTransfer"]
        case .platformAddressWithdrawal:
            return ["kind": "platformAddressWithdrawal"]
        case .shieldFromAddresses:
            return ["kind": "shieldFromAddresses"]
        case .shieldFromIdentity(let identityId):
            return ["kind": "shieldFromIdentity", "identityId": DashSdkMarshal.hex(identityId)]
        // A kind the Swift SDK does not know, and one it has a case for that `PendingOperationKind`
        // of `src/types.ts` does not name yet.
        default:
            return ["kind": "unknown", "tag": NSNumber(value: kind.tag)]
        }
    }

    private static func pendingOperationStatus(_ status: PendingOperationStatus) -> [String: Any] {
        switch status {
        case .recorded: return ["kind": "recorded"]
        case .dispatched: return ["kind": "dispatched"]
        case .landed(let height): return ["kind": "landed", "height": DashSdkMarshal.decimal(height)]
        case .failedPaid(let height, let code):
            return ["kind": "failedPaid", "height": DashSdkMarshal.decimal(height), "code": NSNumber(value: code)]
        case .cannotLand: return ["kind": "cannotLand"]
        case .unattributed(let height):
            return ["kind": "unattributed", "height": DashSdkMarshal.decimal(height)]
        case .abandoned: return ["kind": "abandoned"]
        case .unreadable: return ["kind": "unreadable"]
        }
    }
}
