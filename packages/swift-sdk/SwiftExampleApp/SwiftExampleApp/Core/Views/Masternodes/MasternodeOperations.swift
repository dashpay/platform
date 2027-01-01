import Foundation
import SwiftDashSDK

/// The masternode the operation screens act on, whichever screen opened them.
struct OperatedMasternode: Equatable {
    /// Who holds the masternode's current owner and operator keys.
    enum Keys: Equatable {
        /// A wallet, which also pays the fee. An index is `nil` for a key it
        /// does not hold.
        case wallet(walletId: Data, ownerKeyIndex: UInt32?, operatorKeyIndex: UInt32?)
        /// The person types the key, and picks the wallet that pays.
        case typed
    }

    /// 32 wire-order bytes.
    let proTxHash: Data
    let isEvonode: Bool
    let payoutAddress: String?
    let serviceAddress: String?
    let platformNodeId: Data?
    let platformHTTPPort: UInt16?
    let keys: Keys

    /// The wallet the masternode belongs to, `nil` for a tracked one.
    var ownWalletId: Data? {
        if case .wallet(let walletId, _, _) = keys { return walletId }
        return nil
    }

    var canUpdateService: Bool {
        if case .wallet(_, _, let operatorKeyIndex) = keys { return operatorKeyIndex != nil }
        return true
    }

    var canRotateKeys: Bool {
        if case .wallet(_, let ownerKeyIndex, _) = keys { return ownerKeyIndex != nil }
        return true
    }
}

extension OperatedMasternode {
    /// - Parameter ownerKeyIndex: the owner key's index as Rust resolved it
    ///   (`masternodeWithdrawalKeys`), `nil` when this wallet does not hold it.
    init(_ masternode: PersistentMasternode, httpPort: UInt16?, ownerKeyIndex: UInt32?) {
        self.init(
            proTxHash: masternode.proTxHash,
            isEvonode: masternode.isEvonode,
            payoutAddress: masternode.payoutAddress,
            serviceAddress: masternode.serviceAddress,
            platformNodeId: masternode.platformNodeId,
            platformHTTPPort: httpPort,
            keys: .wallet(
                walletId: masternode.walletId,
                ownerKeyIndex: ownerKeyIndex,
                operatorKeyIndex: masternode.operatorInWallet ? masternode.operatorKeyIndex : nil))
    }

    init(tracked record: PlatformMasternode) {
        self.init(
            proTxHash: record.proTxHash,
            isEvonode: record.isEvonode,
            payoutAddress: record.payoutAddress,
            serviceAddress: record.serviceAddress,
            platformNodeId: record.platformNodeId,
            platformHTTPPort: record.platformHTTPPort,
            keys: .typed)
    }
}

/// What a masternode served with before its operator key was rotated. The
/// rotation clears these on the network, and the transaction that reactivates
/// the masternode has to state them again, so they are kept on this device.
struct MasternodeServiceValues: Codable, Equatable {
    /// A wallet's operator key.
    struct OperatorKey: Codable, Equatable {
        let walletId: Data
        let index: UInt32
    }

    var serviceAddress: String?
    var platformNodeId: Data?
    var platformHTTPPort: UInt16?
    /// The key the last rotation known to have been sent moved the operator to.
    var operatorKey: OperatorKey?
    /// The key of a later rotation whose outcome this device does not know: no
    /// error said that nothing was sent, or the app was closed meanwhile.
    var attemptedOperatorKey: OperatorKey?

    /// The key the reactivation form starts with.
    var reactivationKey: OperatorKey? { operatorKey ?? attemptedOperatorKey }

    /// Said beside the form when another key may be the operator's by now.
    var uncertainKeyNote: String? {
        guard let attempted = attemptedOperatorKey else { return nil }
        guard operatorKey != nil else {
            return "The rotation to operator key index \(attempted.index) may not have been sent. "
                + "If the masternode still shows its earlier operator key, it needs no reactivation."
        }
        return "A later rotation, to operator key index \(attempted.index), may have been sent. "
            + "If the masternode shows that key, use its index and its wallet instead."
    }

    private static func key(_ proTxHash: Data) -> String {
        "masternodeServiceValues.\(proTxHash.toHexString())"
    }

    static func stored(for proTxHash: Data, in defaults: UserDefaults = .standard) -> MasternodeServiceValues? {
        defaults.data(forKey: key(proTxHash)).flatMap { try? JSONDecoder().decode(Self.self, from: $0) }
    }

    private func store(for proTxHash: Data, in defaults: UserDefaults) {
        defaults.set(try? JSONEncoder().encode(self), forKey: Self.key(proTxHash))
    }

    /// Rotate the operator of `masternode` to `newKey` with `send`.
    ///
    /// What the masternode serves with now is kept before the send: once the
    /// rotation is mined the network has cleared it, and the app may have been
    /// closed by then. A value the network shows none of keeps its earlier
    /// one, for a second rotation before a reactivation. `newKey` becomes the
    /// operator key only once the rotation was sent. One that nothing says was
    /// not sent stays recorded beside the earlier key, and a refused one
    /// leaves no trace.
    @MainActor
    static func rotating(
        _ masternode: OperatedMasternode, to newKey: OperatorKey, in defaults: UserDefaults = .standard,
        send: @MainActor () async throws -> Data
    ) async throws -> Data {
        let proTxHash = masternode.proTxHash
        var values = stored(for: proTxHash, in: defaults) ?? MasternodeServiceValues()
        values.serviceAddress = masternode.serviceAddress ?? values.serviceAddress
        values.platformNodeId = masternode.platformNodeId ?? values.platformNodeId
        values.platformHTTPPort = masternode.platformHTTPPort ?? values.platformHTTPPort
        let earlierAttempt = values.attemptedOperatorKey
        values.attemptedOperatorKey = newKey
        values.store(for: proTxHash, in: defaults)

        do {
            let txid = try await send()
            values.operatorKey = newKey
            values.attemptedOperatorKey = nil
            values.store(for: proTxHash, in: defaults)
            return txid
        } catch {
            if !PaymentFailure.holdsSubmission(after: error) {
                values.attemptedOperatorKey = earlierAttempt
                values.store(for: proTxHash, in: defaults)
            }
            throw error
        }
    }
}

/// A form field that may be left empty: what it holds, or that it holds
/// something that cannot be read.
enum OptionalEntry<Value: Equatable>: Equatable {
    case empty
    case value(Value)
    case invalid

    init(_ text: String, parse: (String) -> Value?) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        self = text.isEmpty ? .empty : parse(text).map(Self.value) ?? .invalid
    }

    var value: Value? {
        if case .value(let value) = self { return value }
        return nil
    }

    var isInvalid: Bool { self == .invalid }
}

/// The transaction one masternode's operation screens sent last.
///
/// It is kept outside the screens, one for each masternode: a broadcast goes
/// on when its screen is left, and one whose outcome is unknown must hold
/// every further operation on that masternode until the person confirmed what
/// became of it. It lasts as long as the app's process.
@MainActor
final class MasternodeOperations: ObservableObject {
    enum Operation: String {
        case updateService = "Service update"
        case rotateKeys = "Key rotation"
        case reactivate = "Reactivation"
    }

    @Published private(set) var sending: Operation?
    /// The operation `txid` or `failure` belongs to.
    @Published private(set) var last: Operation?
    /// As explorers print it.
    @Published private(set) var txid: String?
    @Published private(set) var failure: PaymentFailure?

    private static var byMasternode: [Data: MasternodeOperations] = [:]

    static func of(_ proTxHash: Data) -> MasternodeOperations {
        if let operations = byMasternode[proTxHash] { return operations }
        let operations = MasternodeOperations()
        byMasternode[proTxHash] = operations
        return operations
    }

    var canSend: Bool { sending == nil && PaymentFailure.permitsFreshPayment(after: failure) }

    /// Send with `perform`, which returns the txid in wire order. Does nothing
    /// while an operation runs or holds the masternode.
    @discardableResult
    func send(_ operation: Operation, perform: @escaping @MainActor () async throws -> Data) -> Task<Void, Never>? {
        guard canSend else { return nil }
        sending = operation
        last = operation
        txid = nil
        failure = nil
        return Task {
            do {
                txid = MasternodeDisplay.proTxHashHex(try await perform())
            } catch {
                failure = PaymentFailure(error)
            }
            sending = nil
        }
    }

    /// The person checked the history and confirmed it.
    func releaseHold() {
        guard sending == nil else { return }
        failure = nil
        last = nil
    }
}
