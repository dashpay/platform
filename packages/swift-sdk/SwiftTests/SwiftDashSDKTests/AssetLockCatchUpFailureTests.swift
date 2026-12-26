import DashSDKFFI
import Foundation
import XCTest

@testable import SwiftDashSDK

/// What the launch-time asset-lock catch-up reports to the host. The wallet
/// decides whether and when a result is reported and hands that over with the
/// result (`AssetLockCatchUpReportFFI`; its order is tested in Rust). Swift
/// only reads it: a result the wallet does not report is dropped, any other
/// becomes the error to publish, carrying the wallet's rank.
final class AssetLockCatchUpFailureTests: XCTestCase {

    private let txid = Data(repeating: 0xE1, count: 32)

    /// The result of a catch-up that ended with `code`, reported as `report`.
    /// A message is allocated by Rust (`platform_wallet_ffi_handback_failure`
    /// copies it), because `PlatformWalletResult` frees it with Rust's own
    /// destructor; only the code is then replaced with the one under test.
    private func failure(
        code: PlatformWalletFFIResultCode,
        report: AssetLockCatchUpReportFFI,
        message: String? = "detail"
    ) -> PlatformWalletManager.CatchUpFailure? {
        var ffi: PlatformWalletFFIResult
        if let message {
            ffi = message.withCString { platform_wallet_ffi_handback_failure($0) }
        } else {
            ffi = PlatformWalletFFIResult(
                code: code,
                message: nil,
                consensus_code: 0,
                consensus_kind: PLATFORM_WALLET_FFI_CONSENSUS_ERROR_KIND_NONE,
                payment_delivery: PLATFORM_WALLET_FFI_PAYMENT_DELIVERY_NONE,
                held_asset_lock: OutPointFFI(),
                retryable: false,
                platform_refusal: false,
                consensus_detail: nil
            )
        }
        ffi.code = code
        return PlatformWalletManager.catchUpFailure(
            of: PlatformWalletResult(ffi), report: report, txid: txid, vout: 0)
    }

    func testShouldReportNothingForASuccessfulCatchUp() {
        XCTAssertNil(
            failure(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS,
                report: ASSET_LOCK_CATCH_UP_REPORT_FFI_NOT_REPORTED,
                message: nil))
    }

    /// The wallet's word decides, not the code: a failure it does not report
    /// is dropped whatever its code is.
    func testShouldDropAFailureTheWalletDoesNotReport() {
        XCTAssertNil(
            failure(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION,
                report: ASSET_LOCK_CATCH_UP_REPORT_FFI_NOT_REPORTED))
        XCTAssertNil(
            failure(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_UNCONFIRMED,
                report: ASSET_LOCK_CATCH_UP_REPORT_FFI_NOT_REPORTED))
    }

    func testShouldCarryTheWalletsRankWithAReportedFailure() {
        let verdict = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INPUT_CONTESTED,
            report: ASSET_LOCK_CATCH_UP_REPORT_FFI_AT_ONCE)
        guard case .assetLockInputContested? = verdict?.error else {
            return XCTFail("Expected the contested verdict to be surfaced")
        }
        XCTAssertEqual(verdict?.report, ASSET_LOCK_CATCH_UP_REPORT_FFI_AT_ONCE.rawValue)
    }

    /// A lock the catch-up could not send again (no peers after a restart):
    /// whether an earlier send went out is unknown.
    func testShouldSurfaceAnUnconfirmedBroadcastTheWalletReports() {
        let unsent = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_UNCONFIRMED,
            report: ASSET_LOCK_CATCH_UP_REPORT_FFI_AFTER_PASS_LAST)
        guard case .transactionBroadcastUnconfirmed(let message, _)? = unsent?.error else {
            return XCTFail("Expected the unconfirmed broadcast to be surfaced")
        }
        XCTAssertEqual(message, "detail")
        XCTAssertEqual(unsent?.report, ASSET_LOCK_CATCH_UP_REPORT_FFI_AFTER_PASS_LAST.rawValue)
    }

    func testShouldSurfaceAnInvalidHandle() {
        guard case .invalidHandle? = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_HANDLE,
            report: ASSET_LOCK_CATCH_UP_REPORT_FFI_AFTER_PASS_LAST)?.error
        else {
            return XCTFail("Expected the invalid handle to be surfaced")
        }
    }
}
