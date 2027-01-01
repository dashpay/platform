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
    init(_ masternode: PersistentMasternode, httpPort: UInt16?) {
        self.init(
            proTxHash: masternode.proTxHash,
            isEvonode: masternode.isEvonode,
            payoutAddress: masternode.payoutAddress,
            serviceAddress: masternode.serviceAddress,
            platformNodeId: masternode.platformNodeId,
            platformHTTPPort: httpPort,
            keys: .wallet(
                walletId: masternode.walletId,
                ownerKeyIndex: masternode.ownerInWallet ? masternode.ownerKeyIndex : nil,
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
    var serviceAddress: String?
    var platformNodeId: Data?
    var platformHTTPPort: UInt16?
    /// The wallet key the rotation moved the operator to.
    var operatorKeyIndex: UInt32?

    /// These values, with `earlier` ones where the network shows none: a
    /// second rotation before a reactivation reads cleared values.
    func filled(from earlier: MasternodeServiceValues?) -> MasternodeServiceValues {
        MasternodeServiceValues(
            serviceAddress: serviceAddress ?? earlier?.serviceAddress,
            platformNodeId: platformNodeId ?? earlier?.platformNodeId,
            platformHTTPPort: platformHTTPPort ?? earlier?.platformHTTPPort,
            operatorKeyIndex: operatorKeyIndex ?? earlier?.operatorKeyIndex)
    }

    private static func key(_ proTxHash: Data) -> String {
        "masternodeServiceValues.\(proTxHash.toHexString())"
    }

    static func stored(for proTxHash: Data, in defaults: UserDefaults = .standard) -> MasternodeServiceValues? {
        defaults.data(forKey: key(proTxHash)).flatMap { try? JSONDecoder().decode(Self.self, from: $0) }
    }

    /// Keep what `masternode` serves with now, before its operator key moves
    /// to `newOperatorKeyIndex`.
    static func keep(
        of masternode: OperatedMasternode, newOperatorKeyIndex: UInt32, in defaults: UserDefaults = .standard
    ) {
        let values = MasternodeServiceValues(
            serviceAddress: masternode.serviceAddress,
            platformNodeId: masternode.platformNodeId,
            platformHTTPPort: masternode.platformHTTPPort,
            operatorKeyIndex: newOperatorKeyIndex
        ).filled(from: stored(for: masternode.proTxHash, in: defaults))
        defaults.set(try? JSONEncoder().encode(values), forKey: key(masternode.proTxHash))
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
