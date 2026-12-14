import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

/// The Swift surface of the wallet's pending operations: what crosses from
/// Rust is copied, never worked out again.
final class PendingOperationsTests: XCTestCase {
    private func row(
        kind: PendingOperationKindFFI = PENDING_OPERATION_KIND_FFI_IDENTITY_TOP_UP_FROM_ADDRESSES,
        status: PendingOperationStatusFFI = PENDING_OPERATION_STATUS_FFI_DISPATCHED
    ) -> PendingOperationFFI {
        var ffi = PendingOperationFFI()
        withUnsafeMutableBytes(of: &ffi.id) { $0.copyBytes(from: [UInt8](repeating: 7, count: 16)) }
        withUnsafeMutableBytes(of: &ffi.wallet_id) { $0.copyBytes(from: [UInt8](repeating: 9, count: 32)) }
        withUnsafeMutableBytes(of: &ffi.identity_id) { $0.copyBytes(from: [UInt8](repeating: 5, count: 32)) }
        ffi.kind = kind
        ffi.status = status
        ffi.is_open = true
        ffi.outcome_applied = false
        ffi.is_stalled = true
        ffi.can_abandon = true
        ffi.created_at = 100
        ffi.has_last_attempt_at = true
        ffi.last_attempt_at = 160
        ffi.has_closed_at = false
        ffi.closed_at = 0
        ffi.rebroadcasts = 3
        return ffi
    }

    func testShouldCopyEveryFieldOfADispatchedTopUp() throws {
        let operation = try XCTUnwrap(PendingOperation.decode(row()))

        XCTAssertEqual(operation, PendingOperation(
            id: Data(repeating: 7, count: 16),
            walletId: Data(repeating: 9, count: 32),
            kind: .identityTopUpFromAddresses(identityId: Data(repeating: 5, count: 32)),
            status: .dispatched,
            isOpen: true,
            outcomeApplied: false,
            isStalled: true,
            canAbandon: true,
            createdAt: Date(timeIntervalSince1970: 100),
            lastAttemptAt: Date(timeIntervalSince1970: 160),
            closedAt: nil,
            rebroadcasts: 3
        ))
        XCTAssertEqual(operation.idHex, String(repeating: "07", count: 16))
    }

    func testShouldCarryTheHeightAndCodeOfEachKnownOutcome() throws {
        func status(_ status: PendingOperationStatusFFI) throws -> PendingOperationStatus {
            var ffi = row(status: status)
            ffi.height = 77
            ffi.error_code = 10_500
            return try XCTUnwrap(PendingOperation.decode(ffi)).status
        }

        XCTAssertEqual(try status(PENDING_OPERATION_STATUS_FFI_RECORDED), .recorded)
        XCTAssertEqual(try status(PENDING_OPERATION_STATUS_FFI_DISPATCHED), .dispatched)
        XCTAssertEqual(try status(PENDING_OPERATION_STATUS_FFI_LANDED), .landed(height: 77))
        XCTAssertEqual(
            try status(PENDING_OPERATION_STATUS_FFI_FAILED_PAID),
            .failedPaid(height: 77, code: 10_500))
        XCTAssertEqual(try status(PENDING_OPERATION_STATUS_FFI_CANNOT_LAND), .cannotLand)
        XCTAssertEqual(
            try status(PENDING_OPERATION_STATUS_FFI_UNATTRIBUTED), .unattributed(height: 77))
        XCTAssertEqual(try status(PENDING_OPERATION_STATUS_FFI_ABANDONED), .abandoned)
        XCTAssertEqual(try status(PENDING_OPERATION_STATUS_FFI_UNREADABLE), .unreadable)
    }

    func testShouldCarryTheTagOfAKindThisBuildDoesNotKnow() throws {
        var ffi = row(
            kind: PENDING_OPERATION_KIND_FFI_UNKNOWN,
            status: PENDING_OPERATION_STATUS_FFI_UNREADABLE)
        ffi.kind_tag = 900
        ffi.has_last_attempt_at = false
        ffi.has_closed_at = true
        ffi.closed_at = 500

        let operation = try XCTUnwrap(PendingOperation.decode(ffi))

        XCTAssertEqual(operation.kind, .unknown(tag: 900))
        XCTAssertNil(operation.lastAttemptAt)
        XCTAssertEqual(operation.closedAt, Date(timeIntervalSince1970: 500))
    }

    func testShouldRejectARowWhoseKindOrStatusHasNoCase() {
        XCTAssertNil(PendingOperation.decode(row(kind: PendingOperationKindFFI(rawValue: 99))))
        XCTAssertNil(PendingOperation.decode(row(status: PendingOperationStatusFFI(rawValue: 99))))
    }

    func testShouldCarryTheReasonOfAnUnavailableStore() {
        XCTAssertEqual(
            PendingOperationStoreStatus.decode(PENDING_OPERATION_STORE_STATUS_FFI_IN_MEMORY, reason: nil),
            .inMemory)
        XCTAssertEqual(
            PendingOperationStoreStatus.decode(PENDING_OPERATION_STORE_STATUS_FFI_FILE, reason: nil),
            .file)
        XCTAssertEqual(
            PendingOperationStoreStatus.decode(
                PENDING_OPERATION_STORE_STATUS_FFI_UNAVAILABLE, reason: "held by another manager"),
            .unavailable(reason: "held by another manager"))
        XCTAssertNil(PendingOperationStoreStatus.decode(
            PendingOperationStoreStatusFFI(rawValue: 99), reason: nil))
    }

    /// Codes 101 and 102 keep the id of the earlier operation as bytes, with
    /// Rust's class; a detail that is not the documented object degrades to
    /// `.unknown`.
    func testShouldTypeTheRefusalsAPendingOperationCauses() {
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let detail = #"{"operationId":"000102030405060708090a0b0c0d0e0f"}"#
        let id = Data((0..<16).map { UInt8($0) })

        let inProgress = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_OPERATION_IN_PROGRESS)
        XCTAssertEqual(inProgress.rawValue, 101)
        guard case .pendingOperationInProgress(let first, let payment) = PlatformWalletError(
            code: inProgress, message: detail, payment: notSent)
        else { return XCTFail("lost the typed in-progress refusal") }
        XCTAssertEqual(first, id)
        XCTAssertEqual(payment, notSent)

        let executed = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_EARLIER_OPERATION_EXECUTED)
        XCTAssertEqual(executed.rawValue, 102)
        guard case .earlierOperationExecuted(let second, _) = PlatformWalletError(
            code: executed, message: detail, payment: notSent)
        else { return XCTFail("lost the typed earlier-operation refusal") }
        XCTAssertEqual(second, id)

        for malformed in ["not json", #"{"operationId":"00"}"#, #"{"operationId":"zz0102030405060708090a0b0c0d0e0f"}"#] {
            guard case .unknown = PlatformWalletError(code: inProgress, message: malformed) else {
                return XCTFail("a malformed detail must degrade to unknown: \(malformed)")
            }
        }
    }

    func testShouldTypeTheStoreAndAbandonRefusals() {
        let store = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_OPERATION_STORE)
        XCTAssertEqual(store.rawValue, 103)
        guard case .pendingOperationStore(let reason, _) = PlatformWalletError(
            code: store, message: "unavailable")
        else { return XCTFail("lost the typed store refusal") }
        XCTAssertEqual(reason, "unavailable")

        let notAbandoned = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_PENDING_OPERATION_NOT_ABANDONED)
        XCTAssertEqual(notAbandoned.rawValue, 104)
        guard case .pendingOperationNotAbandoned = PlatformWalletError(
            code: notAbandoned, message: "not acknowledged")
        else { return XCTFail("lost the typed abandon refusal") }
    }

    /// The directory is made per network, excluded from backups, and the
    /// file inside it is not created by Swift: Rust opens it.
    func testShouldPrepareOneBackupExcludedDirectoryPerNetwork() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let testnet = try PlatformWalletManager.preparePendingOperationsFile(in: root, network: .testnet)
        let mainnet = try PlatformWalletManager.preparePendingOperationsFile(in: root, network: .mainnet)
        // Asking again changes nothing.
        XCTAssertEqual(
            try PlatformWalletManager.preparePendingOperationsFile(in: root, network: .testnet),
            testnet)

        XCTAssertEqual(testnet.lastPathComponent, "outbox.sqlite")
        XCTAssertNotEqual(testnet.deletingLastPathComponent(), mainnet.deletingLastPathComponent())
        XCTAssertEqual(
            testnet.deletingLastPathComponent().deletingLastPathComponent().lastPathComponent,
            "PendingOperations")
        XCTAssertFalse(FileManager.default.fileExists(atPath: testnet.path))
        let values = try testnet.deletingLastPathComponent()
            .resourceValues(forKeys: [.isExcludedFromBackupKey, .isDirectoryKey])
        XCTAssertEqual(values.isDirectory, true)
        XCTAssertEqual(values.isExcludedFromBackup, true)
    }

    /// Without a configured manager nothing is read from Rust.
    @MainActor
    func testShouldRefuseEveryReadBeforeTheManagerIsConfigured() {
        let manager = PlatformWalletManager()
        let wallet = Data(repeating: 1, count: 32)

        XCTAssertThrowsError(try manager.pendingOperationStoreStatus())
        XCTAssertThrowsError(try manager.pendingOperations(walletId: wallet))
        XCTAssertThrowsError(try manager.abandonPendingOperation(
            walletId: wallet,
            operationId: Data(repeating: 2, count: 16),
            acknowledgingPossibleExecution: true))
        XCTAssertNil(manager.lastResolvedPendingOperation)
    }
}
