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
            consensus_kind: ConsensusErrorKindNone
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
            consensus_kind: ConsensusErrorKindNone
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
            consensus_kind: ConsensusErrorKindNone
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
}
