import DashSDKFFI
import Foundation
import XCTest

@testable import SwiftDashSDK

/// What the launch-time asset-lock catch-up reports to the host, and in which
/// order. Rust decides both (`asset_lock_manager_catch_up_report`); these
/// tests run real results through it. Only an ordinary proof wait that did
/// not finish (`errorWalletOperation`) is dropped, so a registration or
/// top-up that cannot move never sits "in progress" with nothing said.
final class AssetLockCatchUpFailureTests: XCTestCase {

    private let txid = Data(repeating: 0xE1, count: 32)

    /// The result of a catch-up that ended with `code`. A message is
    /// allocated by Rust (`platform_wallet_ffi_handback_failure` copies it),
    /// because `PlatformWalletResult` frees it with Rust's own destructor;
    /// only the code is then replaced with the one under test.
    private func failure(
        code: PlatformWalletFFIResultCode,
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
                retryable: false
            )
        }
        ffi.code = code
        return PlatformWalletManager.catchUpFailure(
            of: PlatformWalletResult(ffi), txid: txid, vout: 0)
    }

    func testShouldReportNothingForASuccessfulCatchUp() {
        XCTAssertNil(failure(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil))
    }

    func testShouldDropAnOrdinaryProofWaitThatDidNotFinish() {
        XCTAssertNil(failure(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION))
    }

    func testShouldPublishTheDoubleSpendVerdictAtOnce() {
        let failure = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INPUT_CONTESTED)
        guard case .assetLockInputContested? = failure?.error else {
            return XCTFail("Expected the contested verdict to be surfaced")
        }
        XCTAssertEqual(failure?.report, ASSET_LOCK_CATCH_UP_REPORT_FFI_AT_ONCE.rawValue)
    }

    /// The code Rust's catch-up gives a lock it could not send again (no
    /// peers after a restart): whether an earlier send went out is unknown.
    func testShouldSurfaceAnUnconfirmedBroadcast() {
        let failure = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_UNCONFIRMED)
        guard case .transactionBroadcastUnconfirmed(let message, _)? = failure?.error else {
            return XCTFail("Expected the unconfirmed broadcast to be surfaced")
        }
        XCTAssertEqual(message, "detail")
    }

    func testShouldSurfaceAnInvalidHandle() {
        guard case .invalidHandle? = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_HANDLE)?.error
        else {
            return XCTFail("Expected the invalid handle to be surfaced")
        }
    }

    /// With one error slot, the input-cap refusal goes ahead of any other
    /// held-back failure, and both behind a verdict.
    func testShouldHoldTheInputCapRefusalAheadOfOtherFailures() throws {
        let verdict = try XCTUnwrap(
            failure(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INPUT_CONTESTED))
        let cap = try XCTUnwrap(
            failure(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_TOO_MANY_INPUTS))
        let unsent = try XCTUnwrap(
            failure(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_UNCONFIRMED))
        XCTAssertLessThan(verdict.report, cap.report)
        XCTAssertLessThan(cap.report, unsent.report)
    }
}
