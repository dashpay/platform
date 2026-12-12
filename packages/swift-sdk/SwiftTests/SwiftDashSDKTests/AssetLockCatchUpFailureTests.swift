import DashSDKFFI
import Foundation
import XCTest

@testable import SwiftDashSDK

/// What the launch-time asset-lock catch-up reports to the host. Only an
/// ordinary proof wait that did not finish (`errorWalletOperation`, the code
/// Rust folds it into) is dropped; every other failure reaches the caller, so
/// a registration or top-up never sits "in progress" with nothing said.
final class AssetLockCatchUpFailureTests: XCTestCase {

    private let txid = Data(repeating: 0xE1, count: 32)

    /// The result of a catch-up that ended with `code`. A message is
    /// allocated by Rust (`platform_wallet_ffi_handback_failure` copies it),
    /// because `PlatformWalletResult` frees it with Rust's own destructor;
    /// only the code is then replaced with the one under test.
    private func failure(
        code: PlatformWalletFFIResultCode,
        message: String? = "detail"
    ) -> PlatformWalletError? {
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

    func testShouldKeepSurfacingTheDoubleSpendVerdict() {
        guard case .assetLockInputContested? = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_ASSET_LOCK_INPUT_CONTESTED)
        else {
            return XCTFail("Expected the contested verdict to be surfaced")
        }
    }

    /// The code Rust's catch-up gives a lock it could not send again (no
    /// peers after a restart): whether an earlier send went out is unknown.
    func testShouldSurfaceAnUnconfirmedBroadcast() {
        guard case .transactionBroadcastUnconfirmed(let message, _)? = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_TRANSACTION_BROADCAST_UNCONFIRMED)
        else {
            return XCTFail("Expected the unconfirmed broadcast to be surfaced")
        }
        XCTAssertEqual(message, "detail")
    }

    func testShouldSurfaceAnInvalidHandle() {
        guard case .invalidHandle? = failure(
            code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_INVALID_HANDLE)
        else {
            return XCTFail("Expected the invalid handle to be surfaced")
        }
    }
}
