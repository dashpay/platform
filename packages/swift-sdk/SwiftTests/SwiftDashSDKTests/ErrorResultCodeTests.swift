import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// `PlatformWalletError.resultCode` and `SDKError.resultCode` hand back the
/// Rust code an error was built from, so a host that passes errors on (a
/// bridge to another language) carries the code and needs no table of its own.
final class ErrorResultCodeTests: XCTestCase {

    /// A message each code's case decodes. The codes whose detail is JSON
    /// degrade to `.unknown` on anything else.
    private func detail(for code: PlatformWalletResultCode) -> String {
        switch code {
        case .errorDocumentPriceChanged:
            return "{\"documentId\":\"doc\",\"expected\":1,\"actual\":2}"
        case .errorInsufficientIdentityCredits:
            return "{\"identityId\":\"id\",\"required\":2,\"available\":1}"
        case .errorContestedNameNotTradable:
            return "{\"label\":\"alice\",\"endsAtMs\":0}"
        case .errorInvitationKeysAlreadyRegistered:
            return "{\"identityId\":null}"
        case .errorInvitationClaimedByThisWallet:
            return "{\"identityId\":\"id\"}"
        case .errorInvitationVoucherTooSmall:
            return #"{"amountDuffs":1,"requiredDuffs":2}"#
        case .errorAssetLockFeeAboveCeiling:
            return "{\"feeDuffs\":2,\"maxFeeDuffs\":1}"
        case .errorIdentityFundingBelowMinimum:
            return "{\"fundingDuffs\":1,\"minimumDuffs\":2}"
        case .errorNewIdentityClassicalDashPayKeys:
            return "{\"keyIds\":[2,3],\"networkVersion\":16}"
        case .errorIdentityUpdateKeysAlreadyHeld:
            return "{\"identityId\":\"id\",\"keyIds\":[1]}"
        case .errorAssetLockRegistrationSlotMismatch:
            return "{\"outPoint\":\"ab:0\",\"recordedIdentityIndex\":1,\"requestedIdentityIndex\":2}"
        case .errorIdentityKeysNotDerivedAtSlot:
            return "{\"outPoint\":\"ab:0\",\"identityIndex\":1,\"keyIds\":[0]}"
        case .errorUnfinishedAssetLocks:
            return "{\"outPoints\":[\"ab:0\"]}"
        case .errorAddressFeeAboveLimit:
            return "{\"feeCredits\":2,\"maxFeeCredits\":1}"
        case .errorPendingOperationInProgress, .errorEarlierOperationExecuted:
            return "{\"operationId\":\"000102030405060708090a0b0c0d0e0f\"}"
        default:
            return "detail"
        }
    }

    /// Every code the Swift mirror knows reaches a case that reads it back,
    /// so a code added to the mirror and its case without this accessor's
    /// arm fails here (the accessor's switch already fails to compile for a
    /// new case without an arm).
    func testShouldReadBackTheCodeEveryWalletErrorWasBuiltFrom() {
        var checked = 0
        for raw in Int32(1)...Int32(1023) {
            guard let code = PlatformWalletResultCode(rawValue: raw) else { continue }
            let error = PlatformWalletError(code: code, message: detail(for: code))
            XCTAssertEqual(error.resultCode, code, "code \(raw)")
            XCTAssertEqual(error.resultCode.rawValue, raw, "code \(raw)")
            checked += 1
        }
        // The mirror's codes other than `success`. A code added to or removed
        // from the mirror changes this number, so this test is read again.
        XCTAssertEqual(checked, 120, "the mirror's codes were not all visited")
    }

    /// The catch-all builds two cases, and a detail that does not decode
    /// degrades to `.unknown`: all of them read 99.
    func testShouldReadTheCatchAllCodeForTheCatchAllCases() {
        let verdict = PlatformWalletError(
            code: .errorUnknown,
            message: "refused",
            consensus: PlatformConsensusError(code: 40722, kind: .state)
        )
        guard case .consensusRejection = verdict else {
            return XCTFail("expected consensusRejection, got \(verdict)")
        }
        XCTAssertEqual(verdict.resultCode, .errorUnknown)
        XCTAssertEqual(PlatformWalletError(code: .errorUnknown, message: "x").resultCode, .errorUnknown)

        let degraded = PlatformWalletError(code: .errorDocumentPriceChanged, message: "not json")
        guard case .unknown = degraded else {
            return XCTFail("expected an undecodable detail to degrade to unknown, got \(degraded)")
        }
        XCTAssertEqual(degraded.resultCode, .errorUnknown)
    }

    /// A case Swift throws before asking Rust reads its case's code, and keeps
    /// no payment class.
    func testShouldReadTheCaseCodeOfAnErrorSwiftThrewItself() {
        let error = PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        XCTAssertEqual(error.resultCode, .errorInvalidParameter)
        XCTAssertEqual(error.resultCode.rawValue, 2)
        XCTAssertNil(error.payment)
    }

    /// Each coarse SDK error case reads the `DashSDKErrorCode` it was decoded
    /// from.
    func testShouldReadBackTheCodeEverySdkErrorWasBuiltFrom() {
        let codes: [UInt32] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 99,
                               StateTransitionResultUnconfirmed.rawValue,
                               IdentityCreateKeysRefused.rawValue,
                               RandomValuesNotWritten.rawValue]
        for raw in codes {
            let error = SDKError.fromDashSDKError(DashSDKError(
                code: DashSDKErrorCode(rawValue: raw),
                message: nil,
                consensus_code: 0,
                consensus_kind: ConsensusErrorKindNone,
                consensus_detail: nil,
                refusal_receipt: nil,
                refusal_state_around_block: nil
            ))
            XCTAssertEqual(error.resultCode, raw, "code \(raw), decoded as \(error)")
        }
    }

    /// A verdict replaces the coarse code, and a code with no case of its own
    /// becomes `.unknown`: neither carries a code.
    func testShouldReadNoCodeForAnSdkErrorThatCarriesNone() {
        let verdict = SDKError.fromDashSDKError(DashSDKError(
            code: DashSDKErrorCode(rawValue: 5),
            message: nil,
            consensus_code: 10422,
            consensus_kind: ConsensusErrorKindBasic,
            consensus_detail: nil,
            refusal_receipt: nil,
            refusal_state_around_block: nil
        ))
        guard case .consensusRejection = verdict else {
            return XCTFail("expected consensusRejection, got \(verdict)")
        }
        XCTAssertNil(verdict.resultCode)

        // 10 is DriveInternalError, which SDKError has no case for.
        let unnamed = SDKError.fromDashSDKError(DashSDKError(
            code: DashSDKErrorCode(rawValue: 10),
            message: nil,
            consensus_code: 0,
            consensus_kind: ConsensusErrorKindNone,
            consensus_detail: nil,
            refusal_receipt: nil,
            refusal_state_around_block: nil
        ))
        guard case .unknown = unnamed else {
            return XCTFail("expected unknown, got \(unnamed)")
        }
        XCTAssertNil(unnamed.resultCode)
    }
}
