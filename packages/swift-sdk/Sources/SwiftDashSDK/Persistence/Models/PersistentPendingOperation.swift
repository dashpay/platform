import Foundation
import SwiftData

/// One operation the wallet sent, or is about to send, and does not yet know
/// the outcome of: a row of Rust's pending operations, kept here because
/// this app's storage is SwiftData.
///
/// Rust owns what a row means. `body` is the whole record in Rust's
/// encoding: Swift stores it and hands it back untouched, and asks Rust
/// (`PlatformWalletManager.pendingOperations(walletId:)`) what the operation
/// is and where it stands. The plain columns exist so that Swift can find
/// rows (by id, by wallet, the open ones) and remove a wallet's rows.
@Model
public final class PersistentPendingOperation {
    /// The 16-byte id Rust gave the operation.
    @Attribute(.unique) public var operationId: Data
    public var networkRaw: UInt32
    public var walletId: Data
    /// The intent the operation holds while it is open: a second operation
    /// of the wallet with the same key is refused.
    public var intentKey: String
    /// Whether the operation still holds its intent key and its gates.
    public var isOpen: Bool
    /// Seconds since the Unix epoch.
    public var createdAt: Int64
    public var closedAt: Int64?
    public var body: Data
    /// The resources the operation holds while it is open.
    @Relationship(deleteRule: .cascade, inverse: \PersistentPendingOperationGate.operation)
    public var gates: [PersistentPendingOperationGate] = []

    public init(
        operationId: Data,
        networkRaw: UInt32,
        walletId: Data,
        intentKey: String,
        isOpen: Bool,
        createdAt: Int64,
        closedAt: Int64?,
        body: Data
    ) {
        self.operationId = operationId
        self.networkRaw = networkRaw
        self.walletId = walletId
        self.intentKey = intentKey
        self.isOpen = isOpen
        self.createdAt = createdAt
        self.closedAt = closedAt
        self.body = body
    }
}

/// A resource an open pending operation holds, as the key Rust compares: a
/// second operation of the wallet that names the same key is refused.
@Model
public final class PersistentPendingOperationGate {
    public var key: Data
    public var operation: PersistentPendingOperation?

    public init(key: Data, operation: PersistentPendingOperation) {
        self.key = key
        self.operation = operation
    }
}
