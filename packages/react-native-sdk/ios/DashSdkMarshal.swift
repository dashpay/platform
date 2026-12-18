import Foundation

/// Converts the values that cross the React Native bridge into the Swift
/// SDK's types and back, following the encoding rules of `src/types.ts`:
/// bytes are lowercase hex without `0x`, every 64-bit quantity is a decimal
/// string, and account numbers, indexes, limits and page counts are numbers.
///
/// A value that cannot be converted (hex that is not hex, a byte string of
/// the wrong length for its type, a decimal string that is not one, a number
/// that is not a 32-bit integer, a tag this version does not know) is
/// refused here with a `bridge` error, before any SDK call. Nothing else is
/// checked: ranges, formats and every other rule belong to the SDK.
///
/// The byte lengths are part of the type, not validation: the Swift SDK
/// takes identifiers as `Data` and stops the process on one that is not 32
/// bytes long (`Identifier.withFFIBytes`), so a wrong length must never
/// reach it.
enum DashSdkMarshal {
    // MARK: - Fixed sizes of the byte types in `src/types.ts`

    /// `WalletId` and `IdentityId`.
    static let idLength = 32
    /// `ShieldedAddress`: a raw Orchard address.
    static let shieldedAddressLength = 43

    // MARK: - Input

    /// Decodes a hex string of exactly `length` bytes.
    static func bytes(_ hex: String, length: Int, field: String) throws -> Data {
        let data = try bytes(hex, field: field)
        guard data.count == length else {
            throw DashSdkBridgeError(
                "\(field) must be \(length) bytes (\(length * 2) hex characters), got \(data.count) bytes")
        }
        return data
    }

    /// Decodes a hex string of any length.
    static func bytes(_ hex: String, field: String) throws -> Data {
        let digits = Array(hex.utf8)
        guard digits.count % 2 == 0 else {
            throw DashSdkBridgeError("\(field) is not hex: odd number of characters")
        }
        var data = Data(capacity: digits.count / 2)
        var index = 0
        while index < digits.count {
            guard let high = nibble(digits[index]), let low = nibble(digits[index + 1]) else {
                throw DashSdkBridgeError("\(field) is not hex")
            }
            data.append(high << 4 | low)
            index += 2
        }
        return data
    }

    static func optionalBytes(_ hex: String?, length: Int, field: String) throws -> Data? {
        guard let hex else { return nil }
        return try bytes(hex, length: length, field: field)
    }

    static func optionalBytes(_ hex: String?, field: String) throws -> Data? {
        guard let hex else { return nil }
        return try bytes(hex, field: field)
    }

    static func id(_ hex: String, field: String) throws -> Data {
        try bytes(hex, length: idLength, field: field)
    }

    static func optionalId(_ hex: String?, field: String) throws -> Data? {
        try optionalBytes(hex, length: idLength, field: field)
    }

    static func shieldedAddress(_ hex: String, field: String) throws -> Data {
        try bytes(hex, length: shieldedAddressLength, field: field)
    }

    /// An unsigned 64-bit integer written as decimal digits only.
    static func uint64(_ text: String, field: String) throws -> UInt64 {
        guard !text.isEmpty, text.utf8.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }) else {
            throw DashSdkBridgeError("\(field) is not a decimal string of an unsigned 64-bit integer")
        }
        guard let value = UInt64(text, radix: 10) else {
            throw DashSdkBridgeError("\(field) does not fit in an unsigned 64-bit integer")
        }
        return value
    }

    /// A JavaScript number that must be an unsigned 32-bit integer.
    static func uint32(_ number: Double, field: String) throws -> UInt32 {
        guard let value = UInt32(exactly: number) else {
            throw DashSdkBridgeError("\(field) is not an unsigned 32-bit integer")
        }
        return value
    }

    /// A JavaScript array whose elements must all be unsigned 32-bit
    /// integers; `nil` stands for an element that is not a number.
    static func uint32s(_ numbers: [Double?], field: String) throws -> [UInt32] {
        try numbers.map { number in
            guard let number else {
                throw DashSdkBridgeError("\(field) holds an element that is not a number")
            }
            return try uint32(number, field: field)
        }
    }

    /// The networks `src/types.ts` names (`Network`).
    static func network(_ text: String) throws -> Network {
        switch text {
        case "mainnet": return .mainnet
        case "testnet": return .testnet
        default:
            throw DashSdkBridgeError("network must be \"mainnet\" or \"testnet\", got \"\(text)\"")
        }
    }

    /// `ContextProvider`; `nil` when the option was omitted.
    static func contextProvider(_ text: String?) throws -> SDK.ContextProviderKind? {
        switch text {
        case nil: return nil
        case "trusted": return .trusted
        case "adaptive": return .adaptive
        case let other?:
            throw DashSdkBridgeError("contextProvider must be \"trusted\" or \"adaptive\", got \"\(other)\"")
        }
    }

    /// `PaymentAddressKind`.
    static func paymentAddressKind(_ text: String) throws -> DashPayPaymentAddressKind {
        switch text {
        case "core": return .core
        case "platform": return .platform
        case "shielded": return .shielded
        default:
            throw DashSdkBridgeError(
                "kind must be \"core\", \"platform\" or \"shielded\", got \"\(text)\"")
        }
    }

    /// `ShieldedTipSource`, from its tag and the field that tag carries.
    static func tipSource(kind: String, identityId: String?, account: Double?) throws -> ShieldedTipSource {
        switch kind {
        case "identity":
            guard let identityId else {
                throw DashSdkBridgeError("source of kind \"identity\" needs identityId")
            }
            return .identity(try id(identityId, field: "source.identityId"))
        case "account":
            guard let account else {
                throw DashSdkBridgeError("source of kind \"account\" needs account")
            }
            return .account(try uint32(account, field: "source.account"))
        default:
            throw DashSdkBridgeError("source.kind must be \"identity\" or \"account\", got \"\(kind)\"")
        }
    }

    private static func nibble(_ character: UInt8) -> UInt8? {
        switch character {
        case 0x30...0x39: return character - 0x30
        case 0x61...0x66: return character - 0x61 + 10
        case 0x41...0x46: return character - 0x41 + 10
        default: return nil
        }
    }

    // MARK: - Output

    static func hex(_ data: Data) -> String {
        let digits: [UInt8] = Array("0123456789abcdef".utf8)
        var out = [UInt8]()
        out.reserveCapacity(data.count * 2)
        for byte in data {
            out.append(digits[Int(byte >> 4)])
            out.append(digits[Int(byte & 0x0f)])
        }
        return String(decoding: out, as: UTF8.self)
    }

    static func hexList(_ ids: [Data]) -> [String] {
        ids.map(hex)
    }

    static func decimal(_ value: UInt64) -> String {
        String(value)
    }

    /// `null` for JavaScript.
    static func orNull(_ value: Any?) -> Any {
        value ?? NSNull()
    }

    static func profile(_ profile: DashPayProfile) -> [String: Any] {
        [
            "displayName": orNull(profile.displayName),
            "publicMessage": orNull(profile.publicMessage),
            "avatarUrl": orNull(profile.avatarUrl),
            "avatarHash": orNull(profile.avatarHash.map(hex)),
            "avatarFingerprint": orNull(profile.avatarFingerprint.map(hex)),
            "corePaymentAddress": orNull(profile.corePaymentAddress.map(hex)),
            "platformPaymentAddress": orNull(profile.platformPaymentAddress.map(hex)),
            "shieldedAddress": orNull(profile.shieldedAddress.map(hex)),
        ]
    }

    static func balanceSource(_ source: ShieldedBalanceSource) -> String {
        switch source {
        case .noHistory: return "noHistory"
        case .restored: return "restored"
        case .scannedThisSession: return "scannedThisSession"
        }
    }

    /// `ShieldedBalanceState`. The SDK keys accounts by number; they cross
    /// as a list in ascending account order.
    static func balanceState(_ state: ShieldedBalanceState) -> [String: Any] {
        switch state {
        case .unbound:
            return ["kind": "unbound"]
        case .restoreIncomplete:
            return ["kind": "restoreIncomplete"]
        case .ready(let ready):
            let accounts: [[String: Any]] = ready.accounts.keys.sorted().compactMap { number in
                guard let entry = ready.accounts[number] else { return nil }
                return [
                    "account": NSNumber(value: number),
                    "spendableCredits": decimal(entry.spendableCredits),
                    "established": entry.established,
                    "lastScannedIndex": orNull(entry.lastScannedIndex.map(decimal)),
                    "source": balanceSource(entry.source),
                ]
            }
            return [
                "kind": "ready",
                "ordinarySpendableCredits": decimal(ready.ordinarySpendableCredits),
                "ordinaryBalanceEstablished": ready.ordinaryBalanceEstablished,
                "accounts": accounts,
            ]
        }
    }

    /// `ShieldedBalanceUpdate`.
    static func balanceUpdate(_ update: ShieldedBalanceUpdate) -> [String: Any] {
        [
            "walletId": hex(update.walletId),
            "revision": decimal(update.revision),
            "state": balanceState(update.state),
        ]
    }

    static func tipRecipient(_ recipient: ShieldedTipRecipient) -> [String: Any] {
        [
            "identityId": hex(recipient.identityId),
            "address": hex(recipient.address),
        ]
    }

    /// `ShieldedTipReview`.
    static func tipReview(_ review: ShieldedTipReview) -> [String: Any] {
        let change: [String: Any]
        switch review.change {
        case .new:
            change = ["kind": "new"]
        case .unchanged:
            change = ["kind": "unchanged"]
        case .changed(let previous):
            change = ["kind": "changed", "previous": tipRecipient(previous)]
        }
        return [
            "recipient": tipRecipient(review.recipient),
            "change": change,
            "unresolved": review.unresolved,
        ]
    }

    /// `ShieldedIdentityBalance`.
    static func identityBalance(_ balance: ShieldedIdentityBalance) -> [String: Any] {
        switch balance {
        case .unverified:
            return ["kind": "unverified"]
        case .unavailable(let account):
            return ["kind": "unavailable", "account": NSNumber(value: account)]
        case .available(let account, let credits):
            return ["kind": "available", "account": NSNumber(value: account), "credits": decimal(credits)]
        }
    }

    /// `PrivateContactInfo`.
    static func privateContact(_ info: PrivateContactInfo) -> [String: Any] {
        [
            "receivedPrivately": info.receivedPrivately,
            "sentPrivately": info.sentPrivately,
            "shieldedAddress": orNull(info.shieldedAddress.map(hex)),
        ]
    }

    /// `ShieldedActivityEntry`: one `PersistentShieldedActivity` row, its
    /// numbers unchanged. A fee or block height the row does not have, and an
    /// empty identity, counterparty or memo, are `null`.
    static func activityEntry(_ row: PersistentShieldedActivity) -> [String: Any] {
        [
            "account": NSNumber(value: row.accountIndex),
            "entryId": hex(row.entryId),
            "kind": NSNumber(value: row.kindTag),
            "direction": NSNumber(value: row.direction),
            "status": NSNumber(value: row.status),
            "amount": decimal(row.amount),
            "fee": orNull(row.hasFee ? decimal(row.fee) : nil),
            "blockHeight": orNull(row.hasBlockHeight ? decimal(row.blockHeight) : nil),
            "createdAtMs": decimal(row.createdAtMs),
            "identityId": nonEmptyHex(row.identityId),
            "counterparty": nonEmptyHex(row.counterparty),
            "memo": nonEmptyHex(row.memo),
        ]
    }

    /// Hex of `data`, or `null` when it is empty.
    static func nonEmptyHex(_ data: Data) -> Any {
        data.isEmpty ? NSNull() : hex(data)
    }

    /// `DashPaySyncSummary`.
    static func dashPaySyncSummary(_ summary: DashPaySyncSummary) -> [String: Any] {
        [
            "success": NSNumber(value: summary.success),
            "errors": NSNumber(value: summary.errors),
            "syncUnixSeconds": decimal(summary.syncUnixSeconds),
        ]
    }

    /// `PrivateContactSyncReport`. The Swift SDK returns the requests the
    /// pass ingested; `requestCount` is how many there are.
    static func privateSyncReport(_ result: PrivateContactSyncResult) -> [String: Any] {
        [
            "requestCount": NSNumber(value: result.requests.count),
            "pagesRead": NSNumber(value: result.pagesRead),
            "rejectedCount": NSNumber(value: result.rejectedCount),
            "nextPosition": decimal(result.nextPosition),
            "complete": result.complete,
            "unpersistedIdentityCount": NSNumber(value: result.unpersistedIdentityCount),
        ]
    }
}
