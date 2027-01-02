import Foundation
import SwiftData

/// A signed Core transaction Rust stored before it sent it. The row goes when
/// the transaction is recorded (`PersistentTransaction`), was not sent, or lost
/// to another one. A row that is still here at the next launch belongs to a
/// send the app did not survive: Rust sends the transaction then, unless the
/// row is too old.
///
/// Rust owns what a row means and says when to delete it. Swift stores the
/// bytes and hands them back untouched.
@Model
public final class PersistentPendingBroadcast {
    #Unique<PersistentPendingBroadcast>([\.networkRaw, \.walletId, \.txid])
    public var networkRaw: UInt32
    public var walletId: Data
    /// 32 wire-order bytes, as `PersistentTransaction.txid`.
    public var txid: Data
    /// The consensus-encoded transaction.
    public var transactionData: Data
    /// Milliseconds since the Unix epoch, by the device clock.
    public var storedAtMs: UInt64

    public init(
        networkRaw: UInt32,
        walletId: Data,
        txid: Data,
        transactionData: Data,
        storedAtMs: UInt64
    ) {
        self.networkRaw = networkRaw
        self.walletId = walletId
        self.txid = txid
        self.transactionData = transactionData
        self.storedAtMs = storedAtMs
    }

    /// The txid as block explorers show it.
    public var txidHex: String {
        txid.reversed().map { String(format: "%02x", $0) }.joined()
    }
}
