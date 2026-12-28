import Foundation

/// Where `createWallet` keeps a new wallet's mnemonic (`MnemonicStorage` in
/// `src/types.ts`): a Keychain item (`WalletStorage.storeMnemonic(_:for:)`)
/// or this process's memory (`PlatformWalletManager.createWallet(holdMnemonic:)`).
enum DashSdkMnemonicStorage: Equatable {
    case stored
    case hostHeld
}

/// `DevnetOptions` of `src/types.ts`, as given: the Swift SDK checks the name
/// and the URL.
struct DashSdkDevnetOptions: Equatable, Sendable {
    let name: String
    /// `nil`: the Swift SDK's own URL for `name`, `SDK.devnetQuorumBaseURL(name:)`.
    let quorumURL: String?
}

/// Converts checked argument values into the Swift SDK's types, and the SDK's
/// results back into the shapes of `src/types.ts`: bytes as lowercase hex
/// without `0x` (a Core txid or block hash in display order, `displayHex`),
/// every 64-bit quantity as a decimal string, account numbers,
/// indexes, limits and page counts as numbers. The arguments' JavaScript
/// types, hex and decimal strings are checked first, by `DashSdkArguments`.
///
/// A tag this version does not know is refused here with a `bridge` error,
/// before any SDK call. Nothing else is checked: ranges, formats and every
/// other rule belong to the SDK. Messages name the argument, never its value.
enum DashSdkMarshal {
    // MARK: - Input

    /// The networks `src/types.ts` names (`Network`).
    static func network(_ text: String, _ name: String) throws -> Network {
        switch text {
        case "mainnet": return .mainnet
        case "testnet": return .testnet
        case "devnet": return .devnet
        default:
            throw DashSdkBridgeError("\(name) must be \"mainnet\", \"testnet\" or \"devnet\"")
        }
    }

    /// `OpenManagerOptions.devnet`: required for the devnet network, refused
    /// for every other one. Same refusal text as the Android module.
    static func devnet(_ options: DashSdkObject, network: Network) throws -> DashSdkDevnetOptions? {
        let given = try options.optionalObject("devnet")
        guard network == .devnet else {
            if given != nil {
                throw DashSdkBridgeError("\(options.name).devnet is only for network 'devnet'")
            }
            return nil
        }
        guard let given else {
            throw DashSdkBridgeError(
                "\(options.name).devnet is missing: network 'devnet' needs the devnet's name")
        }
        return DashSdkDevnetOptions(
            name: try DashSdkSyncArguments.cString(try given.string("name"), "\(given.name).name"),
            quorumURL: try DashSdkSyncArguments.cString(
                try given.optionalString("quorumUrl"), "\(given.name).quorumUrl"))
    }

    /// `ContextProvider`; `nil` when the option was not given.
    static func contextProvider(_ text: String?, _ name: String) throws -> SDK.ContextProviderKind? {
        switch text {
        case nil: return nil
        case "trusted": return .trusted
        case "adaptive": return .adaptive
        default:
            throw DashSdkBridgeError("\(name) must be \"trusted\" or \"adaptive\"")
        }
    }

    /// `MnemonicStorage`; omitted is `stored`, the Swift SDK's host contract
    /// before host-held mnemonics. Same refusal text as the Android module.
    static func mnemonicStorage(_ text: String?, _ name: String) throws -> DashSdkMnemonicStorage {
        switch text {
        case nil, "stored": return .stored
        case "hostHeld": return .hostHeld
        default:
            throw DashSdkBridgeError("\(name) must be 'stored' or 'hostHeld'")
        }
    }

    /// `PaymentAddressKind`.
    static func paymentAddressKind(_ text: String, _ name: String) throws -> DashPayPaymentAddressKind {
        switch text {
        case "core": return .core
        case "platform": return .platform
        case "shielded": return .shielded
        default:
            throw DashSdkBridgeError("\(name) must be \"core\", \"platform\" or \"shielded\"")
        }
    }

    /// `ShieldedTipSource`, from its tag and the field that tag carries.
    static func tipSource(_ source: DashSdkObject) throws -> ShieldedTipSource {
        switch try source.string("kind") {
        case "identity":
            return .identity(try source.id("identityId"))
        case "account":
            return .account(try source.number("account"))
        default:
            throw DashSdkBridgeError("\(source.name).kind must be \"identity\" or \"account\"")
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

    /// A Core outpoint as the SDKs store it: the txid in wire order, then the
    /// output index as 4 little-endian bytes.
    static let rawOutPointLength = 36

    /// A Core hash the Swift SDK holds in wire order (a txid, a block hash)
    /// as the hex block explorers, Dash Core and the DashPay payments list
    /// show: its bytes reversed. Every Core txid and block hash the module
    /// returns is written with this, so they all read in that one order.
    static func displayHex(_ wire: Data) -> String {
        hex(Data(wire.reversed()))
    }

    /// `displayHex` of `wire`, or `null` when there is none or it is empty
    /// (a row that records no hash).
    static func displayHexOrNull(_ wire: Data?) -> Any {
        guard let wire, !wire.isEmpty else { return NSNull() }
        return displayHex(wire)
    }

    /// A stored 36-byte outpoint (`rawOutPointLength`) as its txid in display
    /// order and its output index. `name` names the value in the `bridge`
    /// error a row of another length gets.
    static func outPoint(_ raw: Data, _ name: String) throws -> (txid: String, vout: UInt32) {
        guard raw.count == rawOutPointLength else {
            throw DashSdkBridgeError("\(name) must be \(rawOutPointLength) bytes, got \(raw.count)")
        }
        // An array indexes from 0; a `Data` slice keeps its parent's indices.
        let bytes = [UInt8](raw)
        let at = DashSdkArguments.txidLength
        let vout: UInt32 = UInt32(bytes[at])
            | UInt32(bytes[at + 1]) << 8
            | UInt32(bytes[at + 2]) << 16
            | UInt32(bytes[at + 3]) << 24
        return (txid: displayHex(Data(bytes[0..<at])), vout: vout)
    }

    /// A stored 36-byte outpoint as `<display-order txid>:<vout>`, the text
    /// the SDKs key asset-lock rows by.
    static func outPointHex(_ raw: Data, _ name: String) throws -> String {
        let split = try outPoint(raw, name)
        return "\(split.txid):\(split.vout)"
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
                    "reservedCredits": decimal(entry.reservedCredits),
                    "established": entry.established,
                    "lastScannedIndex": orNull(entry.lastScannedIndex.map(decimal)),
                    "source": balanceSource(entry.source),
                ]
            }
            return [
                "kind": "ready",
                "ordinarySpendableCredits": decimal(ready.ordinarySpendableCredits),
                "ordinaryReservedCredits": decimal(ready.ordinaryReservedCredits),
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
        case .maybePaid(let recipient):
            change = ["kind": "maybePaid", "recipient": tipRecipient(recipient)]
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

    /// `ReceivedShieldedPayments`.
    static func receivedPayments(_ received: ReceivedShieldedPayments) -> [String: Any] {
        [
            "isEstablished": received.isEstablished,
            "isAccountProved": received.isAccountProved,
            "isEveryContactKnown": received.isEveryContactKnown,
            "loneTransferFee": decimal(received.loneTransferFee),
            "movableCredits": decimal(received.movableCredits),
            "unspentFromContacts": decimal(received.unspentFromContacts),
            "payments": received.payments.map(receivedPayment),
        ]
    }

    private static func receivedPayment(_ payment: ReceivedShieldedPayment) -> [String: Any] {
        let paidTo: [String: Any]
        switch payment.paidTo {
        case .other: paidTo = ["kind": "other"]
        case .ofContact(let contactId): paidTo = ["kind": "contact", "contactId": hex(contactId)]
        case .ofUnknownContact: paidTo = ["kind": "unknownContact"]
        }
        return [
            "noteCommitment": hex(payment.noteCommitment),
            "paidTo": paidTo,
            "credits": decimal(payment.credits),
            "seenAtHeight": decimal(payment.seenAtHeight),
            "firstSeenMs": orNull(payment.firstSeen.map {
                decimal(UInt64(($0.timeIntervalSince1970 * 1_000).rounded()))
            }),
            "isSpent": payment.isSpent,
            "needsOthersToSpend": payment.needsOthersToSpend,
        ]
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
    /// empty identity, counterparty or memo, are `null`. `memoText` is the
    /// memo's text as the wallet reads it
    /// (`PlatformWalletManager.shieldedMemoText`), `null` when it has none.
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
            "memoText": orNull(PlatformWalletManager.shieldedMemoText(row.memo)),
            "noteCommitments": hexes(of: row.noteCmxs, each: 32),
        ]
    }

    /// The whole parts of `count` bytes that `data` holds one after the other, as hex.
    static func hexes(of data: Data, each count: Int) -> [String] {
        let bytes = Data(data)
        return (0..<bytes.count / count).map { hex(bytes.subdata(in: $0 * count..<($0 + 1) * count)) }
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
