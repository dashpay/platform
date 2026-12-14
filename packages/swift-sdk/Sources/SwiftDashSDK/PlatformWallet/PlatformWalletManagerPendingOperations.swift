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
    /// The block at `height` holds it with an error it paid for.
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
    /// In memory, because the manager was configured without a file: a
    /// restart forgets them.
    case inMemory
    /// In the file the manager was configured with.
    case file
    /// Nowhere: the file did not open, for `reason`. What needs the store is
    /// refused before anything is signed
    /// (`PlatformWalletError.pendingOperationStore`) until a manager is
    /// configured that opens the file.
    case unavailable(reason: String)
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
    /// The Swift value of a native status and its reason.
    nonisolated static func decode(
        _ status: PendingOperationStoreStatusFFI,
        reason: String?
    ) -> PendingOperationStoreStatus? {
        switch status {
        case PENDING_OPERATION_STORE_STATUS_FFI_IN_MEMORY: return .inMemory
        case PENDING_OPERATION_STORE_STATUS_FFI_FILE: return .file
        case PENDING_OPERATION_STORE_STATUS_FFI_UNAVAILABLE:
            return .unavailable(reason: reason ?? "")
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

    /// The file a host passes to `configure(sdk:modelContainer:pendingOperationsFile:)`
    /// for `network`: `Application Support/PendingOperations/<network>/outbox.sqlite`,
    /// one file per network.
    ///
    /// Creates the directory and sets two attributes on it before any file
    /// exists in it, so the store's database, its write-ahead log and its
    /// lock file are all created with them:
    ///
    /// - Protection `completeUntilFirstUserAuthentication`. The file holds
    ///   signed state transitions and the ids of the wallet and the identity
    ///   they belong to, and no key. The wallet re-sends and resolves
    ///   operations while the app runs in the background, where a file
    ///   protected with `complete` cannot be opened once the device locks.
    /// - Excluded from backups. A record describes an operation in flight on
    ///   this device when the backup was taken. Restored later, or onto
    ///   another device, it is stale: the wallet would send again bytes that
    ///   settled long ago and hold their addresses until it had resolved
    ///   them. Without the file the wallet's ordinary sync still shows what
    ///   such an operation did.
    public nonisolated static func preparePendingOperationsFile(
        network: Network,
        fileManager: FileManager = .default
    ) throws -> URL {
        let support = try fileManager.url(
            for: .applicationSupportDirectory,
            in: .userDomainMask,
            appropriateFor: nil,
            create: true
        )
        return try preparePendingOperationsFile(
            in: support, network: network, fileManager: fileManager)
    }

    /// `preparePendingOperationsFile(network:fileManager:)` under `root`
    /// instead of Application Support.
    public nonisolated static func preparePendingOperationsFile(
        in root: URL,
        network: Network,
        fileManager: FileManager = .default
    ) throws -> URL {
        var directory = root
            .appendingPathComponent("PendingOperations", isDirectory: true)
            .appendingPathComponent(network.networkName, isDirectory: true)
        try fileManager.createDirectory(
            at: directory,
            withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication]
        )
        // The directory may predate this call with other attributes.
        try fileManager.setAttributes(
            [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication],
            ofItemAtPath: directory.path
        )
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try directory.setResourceValues(values)
        return directory.appendingPathComponent("outbox.sqlite", isDirectory: false)
    }

    /// Where this manager keeps its pending operations.
    public func pendingOperationStoreStatus() throws -> PendingOperationStoreStatus {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        var status = PENDING_OPERATION_STORE_STATUS_FFI_IN_MEMORY
        var reasonPointer: UnsafeMutablePointer<CChar>?
        try platform_wallet_manager_pending_operation_store_status(
            handle, &status, &reasonPointer
        ).check()
        defer { platform_wallet_string_free(reasonPointer) }
        let reason = reasonPointer.map { String(cString: $0) }
        guard let decoded = PendingOperationStoreStatus.decode(status, reason: reason) else {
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
    /// may still execute later. Giving up is safe against a new spend from
    /// the same Platform addresses, of which at most one executes. It is not
    /// safe against asking for the same thing again from other inputs: both
    /// can then execute. Say so to the user first, and pass
    /// `acknowledgingPossibleExecution: true` only once they accepted it;
    /// Rust refuses the call without it, and refuses an operation whose
    /// `canAbandon` is not set (`PlatformWalletError.pendingOperationNotAbandoned`).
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
