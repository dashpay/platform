import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

final class SDKIdentityCreateKeysRefusedErrorTests: XCTestCase {
    func testIdentityCreateKeysRefusedCodeIsTwelve() {
        XCTAssertEqual(IdentityCreateKeysRefused.rawValue, 12)
    }

    func testDirectSDKDecoderMapsKeysRefusedAfterMessageIsFreed() {
        let rendered = "Identity create refused before sending: key type not allowed at protocol version 16"
        let message = strdup(rendered)
        let decoded = SDKError.fromDashSDKError(DashSDKError(
            code: IdentityCreateKeysRefused,
            message: message,
            consensus_code: 0,
            consensus_kind: ConsensusErrorKindNone,
            consensus_detail: nil,
            refusal_receipt: nil,
            refusal_state_around_block: nil
        ))
        free(message)

        guard case .identityCreateKeysRefused(let preserved) = decoded else {
            return XCTFail("Expected keys refused before sending, got \(decoded)")
        }
        XCTAssertEqual(preserved, rendered)
        XCTAssertNil(decoded.consensusError)
        XCTAssertTrue(decoded.localizedDescription.contains("nothing was paid"))
        XCTAssertTrue(decoded.localizedDescription.contains(rendered))
    }

    func testContextualHelperMapsKeysRefusedInsteadOfFallback() {
        let ffi = DashSDKError(
            code: IdentityCreateKeysRefused,
            message: nil,
            consensus_code: 0,
            consensus_kind: ConsensusErrorKindNone,
            consensus_detail: nil,
            refusal_receipt: nil,
            refusal_state_around_block: nil
        )
        let contextual = SDKError.stateTransitionFailure(
            "Identity registration refused", ffiError: ffi,
            otherwise: SDKError.timeout
        )
        guard case .identityCreateKeysRefused(let message) = contextual else {
            return XCTFail("Expected keys refused before sending, got \(contextual)")
        }
        XCTAssertEqual(message, "Identity registration refused")
        XCTAssertNil(contextual.consensusError)
    }

    func testKeysRefusedIsNeitherConsensusRejectionNorUnknownOnBothPaths() {
        let ffi = DashSDKError(
            code: IdentityCreateKeysRefused,
            message: nil,
            consensus_code: 0,
            consensus_kind: ConsensusErrorKindNone,
            consensus_detail: nil,
            refusal_receipt: nil,
            refusal_state_around_block: nil
        )
        for error in [
            SDKError.fromDashSDKError(ffi),
            SDKError.stateTransitionFailure("Refused before sending", ffiError: ffi)
        ] {
            if case .consensusRejection = error {
                XCTFail("Platform refused nothing, so this must not be a consensus rejection: \(error)")
            }
            if case .unknown = error {
                XCTFail("The keys-refused code must not fall through to unknown: \(error)")
            }
            if case .internalError = error {
                XCTFail("The keys-refused code must not fall back to internalError: \(error)")
            }
            guard case .identityCreateKeysRefused = error else {
                return XCTFail("Expected keys refused before sending, got \(error)")
            }
        }
    }

    func testUserFacingHelpersClassKeysRefusedAsValidationWithoutReadingItsText() {
        // Words the text matching reads as a retryable network or timeout
        // error must not decide the class: the same keys cannot succeed.
        for detail in [
            "network timeout",
            "NotActive: key type not active on this network yet (no timeout involved)"
        ] {
            let error = SDKError.identityCreateKeysRefused(detail)
            let displayed = ErrorCategorizer.toUserFacingError(error)
            XCTAssertEqual(displayed.title, "Identity keys refused")
            XCTAssertEqual(displayed.category, .validation)
            XCTAssertFalse(displayed.isRetryable)
            XCTAssertNil(displayed.recoverySuggestion)
            XCTAssertEqual(displayed.message, error.localizedDescription)
            XCTAssertTrue(displayed.message.contains(detail))
            XCTAssertEqual(ErrorFormatter.userFriendlyMessage(from: error), error.localizedDescription)
            XCTAssertEqual(ErrorCategorizer.categorize(error), .validation)
            XCTAssertFalse(ErrorRecovery.isRetryable(category: ErrorCategorizer.categorize(error)))
        }
    }
}
