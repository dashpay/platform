import Foundation
import SwiftData

/// A live view of a Core transaction in one wallet. Read it on the owning
/// ModelContext's executor. Accounting can arrive after the transaction.
public struct WalletTransaction: Identifiable {
    public struct ID: Hashable {
        public let walletId: Data
        public let txid: Data
    }

    public let record: PersistentTransaction
    public let walletId: Data
    public var txid: Data { record.txid }
    public var id: ID { ID(walletId: walletId, txid: txid) }

    /// Membership comes from inputs, outputs and account involvement. A
    /// missing accounting row must never hide a transaction.
    public init?(record: PersistentTransaction, walletId: Data) {
        guard PlatformWalletPersistenceHandler.walletOwnsTransaction(
            walletId: walletId, transaction: record
        ) else { return nil }
        self.record = record
        self.walletId = walletId
    }

    /// Project SwiftData query results or account-specific candidates.
    /// A transfer seen through two accounts appears only once.
    public static func history(for walletId: Data, from records: [PersistentTransaction]) -> [Self] {
        var seen = Set<Data>()
        return records.compactMap { record -> Self? in
            guard seen.insert(record.txid).inserted else { return nil }
            return Self(record: record, walletId: walletId)
        }.sorted { lhs, rhs in
            if (lhs.record.context == 0) != (rhs.record.context == 0) {
                return lhs.record.context == 0
            }
            return lhs.record.firstSeen > rhs.record.firstSeen
        }
    }

    /// Fetch history without requiring a SwiftUI query.
    public static func fetch(for walletId: Data, in context: ModelContext) throws -> [Self] {
        let descriptor = FetchDescriptor<PersistentWallet>(
            predicate: #Predicate { $0.walletId == walletId }
        )
        guard let wallet = try context.fetch(descriptor).first else { return [] }
        let records = try PlatformWalletPersistenceHandler.walletTransactions(
            wallet: wallet, in: context
        )
        return history(for: walletId, from: records)
    }

    private var accounting: PersistentTransactionAccounting? { record.accounting(for: walletId) }

    /// Signed duffs. An unresolved amount is distinct from a known zero.
    public var netAmount: Int64? { accounting?.netAmount }
    /// A CoreDirectionCode, if resolved by Rust.
    public var direction: UInt32? { accounting?.direction }
    /// Nil for recipients, partial funding, or unresolved accounting.
    public var fee: UInt64? { accounting?.fee }

    public var formattedAmount: String {
        netAmount.map(Self.format(duffs:)) ?? "Amount unavailable"
    }

    public static func format(duffs: Int64) -> String {
        let amount = duffs.magnitude
        let fraction = String(format: "%08u", UInt32(amount % 100_000_000))
        return "\(duffs >= 0 ? "+" : "-")\(amount / 100_000_000).\(fraction) DASH"
    }

    public var directionName: String {
        guard let direction else { return "Direction unavailable" }
        switch direction {
        case CoreDirectionCode.incoming: return "Incoming"
        case CoreDirectionCode.outgoing: return "Outgoing"
        case CoreDirectionCode.internalTransfer: return "Internal"
        case CoreDirectionCode.coinJoin: return "CoinJoin"
        default: return "Unknown"
        }
    }

    public var displayDirection: String {
        if record.isAssetLock { return "Asset Lock" }
        if record.isAssetUnlock { return "Asset Unlock" }
        return record.providerSpecialName ?? directionName
    }
}
