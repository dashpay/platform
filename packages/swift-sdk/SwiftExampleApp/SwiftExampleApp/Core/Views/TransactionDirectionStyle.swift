import SwiftUI
import SwiftDashSDK

/// Direction icon, colour and amount slot shared by the transaction list and
/// detail views.
enum TransactionDirectionStyle {
    /// A provider special transaction that moves none of the wallet's balance
    /// shows its kind instead of an amount. A payload-only one has no
    /// accounting row for the wallet (`netAmount` `nil`), never a zero row.
    static func showsProviderKind(_ transaction: PersistentTransaction, netAmount: Int64?) -> Bool {
        transaction.isProviderSpecial && (netAmount ?? 0) == 0
    }

    /// `nil` (no accounting from Rust for this wallet) reads as unknown.
    static func icon(for direction: UInt32?) -> String {
        guard let direction else { return "questionmark.circle" }
        switch direction {
        case CoreDirectionCode.incoming: return "arrow.down.circle.fill"
        case CoreDirectionCode.outgoing: return "arrow.up.circle.fill"
        case CoreDirectionCode.internalTransfer: return "arrow.triangle.2.circlepath"
        case CoreDirectionCode.coinJoin: return "shuffle.circle.fill"
        default: return "questionmark.circle"
        }
    }

    /// Internal transfers share the outgoing colour: they still pay a fee.
    static func color(for direction: UInt32?) -> Color {
        guard let direction else { return .secondary }
        switch direction {
        case CoreDirectionCode.incoming: return .green
        case CoreDirectionCode.outgoing, CoreDirectionCode.internalTransfer: return .red
        case CoreDirectionCode.coinJoin: return .blue
        default: return .secondary
        }
    }
}
