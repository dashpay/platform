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

    func testShouldCarryTheIdentityOfAWithdrawal() throws {
        let operation = try XCTUnwrap(PendingOperation.decode(
            row(kind: PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_WITHDRAWAL)))

        XCTAssertEqual(
            operation.kind, .identityCreditWithdrawal(identityId: Data(repeating: 5, count: 32)))
        XCTAssertEqual(operation.status, .dispatched)
    }

    func testShouldCarryTheSenderAndTheRecipientOfACreditTransfer() throws {
        var ffi = row(kind: PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_TRANSFER)
        withUnsafeMutableBytes(of: &ffi.counterparty_id) {
            $0.copyBytes(from: [UInt8](repeating: 6, count: 32))
        }

        let operation = try XCTUnwrap(PendingOperation.decode(ffi))

        XCTAssertEqual(operation.kind, .identityCreditTransfer(
            identityId: Data(repeating: 5, count: 32),
            recipientId: Data(repeating: 6, count: 32)))
    }

    /// A kind without a case of its own would fail the whole list.
    func testShouldCarryTheSenderOfACreditTransferToAddresses() throws {
        let operation = try XCTUnwrap(PendingOperation.decode(
            row(kind: PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES)))

        XCTAssertEqual(
            operation.kind,
            .identityCreditTransferToAddresses(identityId: Data(repeating: 5, count: 32)))
    }

    /// A kind without a case of its own would fail the whole list.
    func testShouldReadASpendFromPlatformAddresses() throws {
        let transfer = try XCTUnwrap(PendingOperation.decode(
            row(kind: PENDING_OPERATION_KIND_FFI_ADDRESS_FUNDS_TRANSFER)))
        let withdrawal = try XCTUnwrap(PendingOperation.decode(
            row(kind: PENDING_OPERATION_KIND_FFI_ADDRESS_CREDIT_WITHDRAWAL)))
        let shield = try XCTUnwrap(PendingOperation.decode(
            row(kind: PENDING_OPERATION_KIND_FFI_SHIELD_FROM_ADDRESSES)))

        XCTAssertEqual(transfer.kind, .platformAddressTransfer)
        XCTAssertEqual(withdrawal.kind, .platformAddressWithdrawal)
        XCTAssertEqual(shield.kind, .shieldFromAddresses)
        XCTAssertEqual(withdrawal.status, .dispatched)
    }

    func testShouldCarryTheIdentityOfAShield() throws {
        let operation = try XCTUnwrap(PendingOperation.decode(
            row(kind: PENDING_OPERATION_KIND_FFI_SHIELD_FROM_IDENTITY)))

        XCTAssertEqual(
            operation.kind, .shieldFromIdentity(identityId: Data(repeating: 5, count: 32)))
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

    func testShouldGiveTheTagOfEveryKindItHasACaseFor() throws {
        let tags: [(PendingOperationKindFFI, UInt16)] = [
            (PENDING_OPERATION_KIND_FFI_IDENTITY_TOP_UP_FROM_ADDRESSES, 1),
            (PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_WITHDRAWAL, 2),
            (PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_TRANSFER, 16),
            (PENDING_OPERATION_KIND_FFI_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES, 17),
            (PENDING_OPERATION_KIND_FFI_ADDRESS_FUNDS_TRANSFER, 19),
            (PENDING_OPERATION_KIND_FFI_ADDRESS_CREDIT_WITHDRAWAL, 20),
            (PENDING_OPERATION_KIND_FFI_SHIELD_FROM_ADDRESSES, 21),
            (PENDING_OPERATION_KIND_FFI_SHIELD_FROM_IDENTITY, 23),
        ]
        for (kind, tag) in tags {
            XCTAssertEqual(try XCTUnwrap(PendingOperation.decode(row(kind: kind))).kind.tag, tag)
        }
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
        XCTAssertEqual(operation.kind.tag, 900)
        XCTAssertNil(operation.lastAttemptAt)
        XCTAssertEqual(operation.closedAt, Date(timeIntervalSince1970: 500))
    }

    func testShouldRejectARowWhoseKindOrStatusHasNoCase() {
        XCTAssertNil(PendingOperation.decode(row(kind: PendingOperationKindFFI(rawValue: 99))))
        XCTAssertNil(PendingOperation.decode(row(status: PendingOperationStatusFFI(rawValue: 99))))
    }

    func testShouldNameEachPlaceAStoreKeepsItsRecords() {
        XCTAssertEqual(
            PendingOperationStoreStatus.decode(PENDING_OPERATION_STORE_STATUS_FFI_IN_MEMORY), .inMemory)
        XCTAssertEqual(
            PendingOperationStoreStatus.decode(PENDING_OPERATION_STORE_STATUS_FFI_FILE), .file)
        XCTAssertEqual(
            PendingOperationStoreStatus.decode(PENDING_OPERATION_STORE_STATUS_FFI_HOST), .modelContainer)
        XCTAssertNil(PendingOperationStoreStatus.decode(PendingOperationStoreStatusFFI(rawValue: 99)))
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

    /// Code 134 carries the sentence the user reads, not the JSON of 101 and
    /// 102, so the case keeps it whole.
    func testShouldKeepTheMessageOfAnEarlierOperationWithNoKnownOutcome() {
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        let message = "an earlier request (00) for this operation may have executed"

        let code = PlatformWalletResultCode(
            ffi: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_EARLIER_OPERATION_UNATTRIBUTED)
        XCTAssertEqual(code.rawValue, 134)
        let error = PlatformWalletError(code: code, message: message, payment: notSent)
        guard case .earlierOperationUnattributed(let kept, let payment) = error
        else { return XCTFail("lost the typed refusal, got \(error)") }
        XCTAssertEqual(kept, message)
        XCTAssertEqual(payment, notSent)
        XCTAssertEqual(error.errorDescription, message)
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
