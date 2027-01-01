import Foundation
import DashSDKFFI

/// One pending operation of a wallet: an operation that was sent with an
/// outcome the wallet did not see, or one it closed lately. Every field is
/// Rust's; Swift derives nothing from them.
public struct PendingOperation: Sendable, Equatable, Identifiable {
    /// The 16-byte id, which `PlatformWalletError.pendingOperationInProgress`
    /// and `.earlierOperationExecuted` name.
    public let id: Data
    public let walletId: Data
    public let kind: PendingOperationKind
    public let status: PendingOperationStatus
    /// Whether it still holds what it reserved: while it does, the same
    /// operation and any spend from its inputs are refused.
    public let isOpen: Bool
    /// Whether its outcome is written to the wallet's state.
    public let outcomeApplied: Bool
    /// Whether the wallet stopped sending it again. The wallet still looks
    /// for its outcome, and the operation still holds what it reserved.
    public let isStalled: Bool
    /// Whether `abandonPendingOperation` takes it.
    public let canAbandon: Bool
    public let createdAt: Date
    /// When it was last handed to the network, `nil` if it never was.
    public let lastAttemptAt: Date?
    /// When it was closed, `nil` while it is open.
    public let closedAt: Date?
    /// How many times it was sent again after the first send.
    public let rebroadcasts: UInt32

    public init(
        id: Data,
        walletId: Data,
        kind: PendingOperationKind,
        status: PendingOperationStatus,
        isOpen: Bool,
        outcomeApplied: Bool,
        isStalled: Bool,
        canAbandon: Bool,
        createdAt: Date,
        lastAttemptAt: Date?,
        closedAt: Date?,
        rebroadcasts: UInt32
    ) {
        self.id = id
        self.walletId = walletId
        self.kind = kind
        self.status = status
        self.isOpen = isOpen
        self.outcomeApplied = outcomeApplied
        self.isStalled = isStalled
        self.canAbandon = canAbandon
        self.createdAt = createdAt
        self.lastAttemptAt = lastAttemptAt
        self.closedAt = closedAt
        self.rebroadcasts = rebroadcasts
    }

    /// The id as the 32 lowercase hex digits Rust prints it with.
    public var idHex: String {
        id.map { String(format: "%02x", $0) }.joined()
    }
}

public enum PendingOperationKind: Sendable, Equatable {
    /// A top-up of an identity from Platform addresses.
    case identityTopUpFromAddresses(identityId: Data)
    /// A withdrawal of an identity's credits to a Core address.
    case identityCreditWithdrawal(identityId: Data)
    /// A transfer of the credits of the identity `identityId` to the
    /// identity `recipientId`.
    case identityCreditTransfer(identityId: Data, recipientId: Data)
    /// A transfer of the credits of the identity `identityId` to Platform
    /// addresses.
    case identityCreditTransferToAddresses(identityId: Data)
    /// A transfer from Platform addresses of the wallet to other Platform
    /// addresses.
    case platformAddressTransfer
    /// A withdrawal from Platform addresses of the wallet to Core.
    case platformAddressWithdrawal
    /// A shield from Platform addresses of the wallet into the shielded pool,
    /// for this wallet or for someone else.
    case shieldFromAddresses
    /// A shield of the credits of the identity `identityId` into the shielded
    /// pool, for this wallet or for someone else.
    case shieldFromIdentity(identityId: Data)
    /// A kind this build does not know, stored under `tag`.
    case unknown(tag: UInt16)
}

public enum PendingOperationStatus: Sendable, Equatable {
    /// Recorded, and nothing was sent: it is being signed now.
    case recorded
    /// Sent, or possibly sent, and its outcome is not known yet.
    case dispatched
    /// It executed, by `height`.
    case landed(height: UInt64)
    /// It failed in a block, by `height`, with an error it paid for. With a `code` of 0 the error is
    /// not known, and `height` can be that of a later block.
    case failedPaid(height: UInt64, code: UInt32)
    /// It did not execute and never will.
    case cannotLand
    /// Its inputs were used up by `height`, and the wallet could not tell
    /// whether this operation was the one that used them.
    case unattributed(height: UInt64)
    /// The user gave up on it. It may have executed, or may still execute.
    case abandoned
    /// This build cannot read where it stands.
    case unreadable
}

/// Where a manager keeps its pending operations.
public enum PendingOperationStoreStatus: Sendable, Equatable {
    /// In memory, because the manager was configured without a model
    /// container: a restart forgets them.
    case inMemory
    /// In a file Rust owns. No Swift configuration asks for one.
    case file
    /// In the model container the manager was configured with
    /// (`PersistentPendingOperation`). A new address top-up refused with
    /// `PlatformWalletError.pendingOperationStore` was not sent. Listing or
    /// giving up on an earlier operation can also fail with that error,
    /// which says nothing about whether that operation was sent or executed.
    case modelContainer
}

extension PendingOperationKind {
    /// The number the wallet keeps the kind under: a host that names only some
    /// of the kinds shows the others by it.
    public var tag: UInt16 {
        let named: PendingOperationKindFFI
        switch self {
        case .identityTopUpFromAddresses:
            named = PENDING_OPERATION_KIND_FFI_IDENTITY_TOP_UP_FROM_ADDRESSES
        case .identityCreditWithdrawal:
            named = PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_WITHDRAWAL
        case .identityCreditTransfer:
            named = PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_TRANSFER
        case .identityCreditTransferToAddresses:
            named = PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES
        case .platformAddressTransfer:
            named = PENDING_OPERATION_KIND_FFI_ADDRESS_FUNDS_TRANSFER
        case .platformAddressWithdrawal:
            named = PENDING_OPERATION_KIND_FFI_ADDRESS_CREDIT_WITHDRAWAL
        case .shieldFromAddresses:
            named = PENDING_OPERATION_KIND_FFI_SHIELD_FROM_ADDRESSES
        case .shieldFromIdentity:
            named = PENDING_OPERATION_KIND_FFI_SHIELD_FROM_IDENTITY
        case .unknown(let tag):
            return tag
        }
        // A kind with a C value of its own has its tag as that value.
        return UInt16(named.rawValue)
    }
}

extension PendingOperation {
    /// Copies a native row into Swift values. Returns `nil` for a kind or a
    /// status this build of the Swift layer has no case for.
    nonisolated static func decode(_ ffi: PendingOperationFFI) -> PendingOperation? {
        let kind: PendingOperationKind
        switch ffi.kind {
        case PENDING_OPERATION_KIND_FFI_IDENTITY_TOP_UP_FROM_ADDRESSES:
            kind = .identityTopUpFromAddresses(
                identityId: withUnsafeBytes(of: ffi.identity_id) { Data($0) })
        case PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_WITHDRAWAL:
            kind = .identityCreditWithdrawal(
                identityId: withUnsafeBytes(of: ffi.identity_id) { Data($0) })
        case PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_TRANSFER:
            kind = .identityCreditTransfer(
                identityId: withUnsafeBytes(of: ffi.identity_id) { Data($0) },
                recipientId: withUnsafeBytes(of: ffi.counterparty_id) { Data($0) })
        case PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES:
            kind = .identityCreditTransferToAddresses(
                identityId: withUnsafeBytes(of: ffi.identity_id) { Data($0) })
        case PENDING_OPERATION_KIND_FFI_ADDRESS_FUNDS_TRANSFER:
            kind = .platformAddressTransfer
        case PENDING_OPERATION_KIND_FFI_ADDRESS_CREDIT_WITHDRAWAL:
            kind = .platformAddressWithdrawal
        case PENDING_OPERATION_KIND_FFI_SHIELD_FROM_ADDRESSES:
            kind = .shieldFromAddresses
        case PENDING_OPERATION_KIND_FFI_SHIELD_FROM_IDENTITY:
            kind = .shieldFromIdentity(
                identityId: withUnsafeBytes(of: ffi.identity_id) { Data($0) })
        case PENDING_OPERATION_KIND_FFI_UNKNOWN:
            kind = .unknown(tag: ffi.kind_tag)
        default:
            return nil
        }
        let status: PendingOperationStatus
        switch ffi.status {
        case PENDING_OPERATION_STATUS_FFI_RECORDED: status = .recorded
        case PENDING_OPERATION_STATUS_FFI_DISPATCHED: status = .dispatched
        case PENDING_OPERATION_STATUS_FFI_LANDED: status = .landed(height: ffi.height)
        case PENDING_OPERATION_STATUS_FFI_FAILED_PAID:
            status = .failedPaid(height: ffi.height, code: ffi.error_code)
        case PENDING_OPERATION_STATUS_FFI_CANNOT_LAND: status = .cannotLand
        case PENDING_OPERATION_STATUS_FFI_UNATTRIBUTED: status = .unattributed(height: ffi.height)
        case PENDING_OPERATION_STATUS_FFI_ABANDONED: status = .abandoned
        case PENDING_OPERATION_STATUS_FFI_UNREADABLE: status = .unreadable
        default:
            return nil
        }
        return PendingOperation(
            id: withUnsafeBytes(of: ffi.id) { Data($0) },
            walletId: withUnsafeBytes(of: ffi.wallet_id) { Data($0) },
            kind: kind,
            status: status,
            isOpen: ffi.is_open,
            outcomeApplied: ffi.outcome_applied,
            isStalled: ffi.is_stalled,
            canAbandon: ffi.can_abandon,
            createdAt: Date(timeIntervalSince1970: TimeInterval(ffi.created_at)),
            lastAttemptAt: ffi.has_last_attempt_at
                ? Date(timeIntervalSince1970: TimeInterval(ffi.last_attempt_at)) : nil,
            closedAt: ffi.has_closed_at
                ? Date(timeIntervalSince1970: TimeInterval(ffi.closed_at)) : nil,
            rebroadcasts: ffi.rebroadcasts
        )
    }
}

extension PendingOperationStoreStatus {
    /// The Swift value of a native status.
    nonisolated static func decode(
        _ status: PendingOperationStoreStatusFFI
    ) -> PendingOperationStoreStatus? {
        switch status {
        case PENDING_OPERATION_STORE_STATUS_FFI_IN_MEMORY: return .inMemory
        case PENDING_OPERATION_STORE_STATUS_FFI_FILE: return .file
        case PENDING_OPERATION_STORE_STATUS_FFI_HOST: return .modelContainer
        default: return nil
        }
    }
}

/// C trampoline for `on_pending_operation_resolved_fn`. Rust calls it from
/// inside the wallet call or the resume pass that closed the operation, so
/// it only copies the row and hops to the main actor.
func pendingOperationResolvedCallback(
    context: UnsafeMutableRawPointer?,
    operation: UnsafePointer<PendingOperationFFI>?
) {
    guard let context, let operation else { return }
    let handler = Unmanaged<PlatformWalletEventHandler>
        .fromOpaque(context)
        .takeUnretainedValue()
    guard let decoded = PendingOperation.decode(operation.pointee) else {
        SDKLogger.event(
            "pending_operation_resolved_rejected",
            category: .lifecycle,
            severity: .error
        )
        return
    }
    Task { @MainActor [weak manager = handler.manager] in
        manager?.handlePendingOperationResolved(decoded)
    }
}

extension PlatformWalletManager {
    /// Publishes a closed operation unless the manager is shutting down or
    /// not configured.
    func handlePendingOperationResolved(_ operation: PendingOperation) {
        guard !shutdownRequested, isConfigured else { return }
        lastResolvedPendingOperation = operation
    }

    /// Where this manager keeps its pending operations.
    public func pendingOperationStoreStatus() throws -> PendingOperationStoreStatus {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        var status = PENDING_OPERATION_STORE_STATUS_FFI_IN_MEMORY
        try platform_wallet_manager_pending_operation_store_status(handle, &status).check()
        guard let decoded = PendingOperationStoreStatus.decode(status) else {
            throw PlatformWalletError.deserialization("Unknown pending operation store status")
        }
        return decoded
    }

    /// Every pending operation of the wallet the store holds, oldest first:
    /// the open ones, and the closed ones the store still keeps.
    public func pendingOperations(walletId: Data) throws -> [PendingOperation] {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be 32 bytes")
        }
        var rows: UnsafeMutablePointer<PendingOperationFFI>?
        var count: UInt = 0
        try walletId.withUnsafeBytes { wallet in
            try platform_wallet_manager_pending_operations(
                handle,
                wallet.bindMemory(to: UInt8.self).baseAddress,
                &rows,
                &count
            ).check()
        }
        defer { platform_wallet_pending_operations_free(rows, count) }
        guard let rows, count > 0 else { return [] }
        return try UnsafeBufferPointer(start: rows, count: Int(count)).map { row in
            guard let operation = PendingOperation.decode(row) else {
                throw PlatformWalletError.deserialization("Unknown pending operation kind or status")
            }
            return operation
        }
    }

    /// Give up on a pending operation whose outcome is not known: it is
    /// closed without an outcome, the wallet stops sending and resolving it,
    /// and what it reserved is free again.
    ///
    /// This is not a cancel. The operation may already have executed, and it
    /// may still execute later. Giving up does not make asking for the same
    /// thing again safe: a new spend from the same Platform addresses
    /// competes with the old one only while the old one has not executed,
    /// and one from other inputs never does, so both can execute. The user
    /// checks the balance before sending again. Say so to the user first, and pass
    /// `acknowledgingPossibleExecution: true` only once they accepted it;
    /// Rust refuses the call without it, and refuses an operation whose
    /// `canAbandon` is not set (`PlatformWalletError.pendingOperationNotAbandoned`).
    ///
    /// The activity row of a shield reads as unknown once this returns. If the
    /// wallet cannot write that now (it stays busy for a second, or its
    /// shielded keys are not bound), the call is refused with the same error
    /// and the operation stays open, to be given up on again.
    public func abandonPendingOperation(
        walletId: Data,
        operationId: Data,
        acknowledgingPossibleExecution: Bool
    ) throws {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be 32 bytes")
        }
        guard operationId.count == 16 else {
            throw PlatformWalletError.invalidParameter("operationId must be 16 bytes")
        }
        try walletId.withUnsafeBytes { wallet in
            try operationId.withUnsafeBytes { operation in
                try platform_wallet_manager_abandon_pending_operation(
                    handle,
                    wallet.bindMemory(to: UInt8.self).baseAddress,
                    operation.bindMemory(to: UInt8.self).baseAddress,
                    acknowledgingPossibleExecution
                ).check()
            }
        }
    }
}
