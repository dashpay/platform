import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// How the app words the refusals the wallet and Platform make from protocol
/// version 16 on, without a network: each typed case and each consensus code
/// has plain wording, "Nothing was sent." follows Rust's class and never the
/// case, and an error with no wording keeps the SDK's own text.
final class Protocol16RefusalTextTests: XCTestCase {
    private static let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)

    private func consensus(_ code: UInt32, payment: PlatformPaymentClass?) -> PlatformWalletError {
        .consensusRejection(PlatformConsensusError(code: code, kind: .basic), "raw rust text", payment: payment)
    }

    func testShouldWordAFeeAboveTheLimitWithBothAmountsInDash() {
        let error = PlatformWalletError.addressFeeAboveLimit(
            feeCredits: 200_000_000, maxFeeCredits: 100_000_000, payment: Self.notSent)
        XCTAssertEqual(
            PlatformRefusalText.refusal(of: error),
            .feeAboveLimit(feeCredits: 200_000_000, maxFeeCredits: 100_000_000))
        let message = PlatformRefusalText.message(for: error)
        XCTAssertNotNil(message)
        XCTAssertTrue(message?.contains(KeyLimitsFormatting.dash(200_000_000)) == true, message ?? "")
        XCTAssertTrue(message?.contains(KeyLimitsFormatting.dash(100_000_000)) == true, message ?? "")
        XCTAssertTrue(message?.hasSuffix("Nothing was sent.") == true, message ?? "")
    }

    func testShouldWordEveryTypedRefusal() {
        let cases: [(PlatformWalletError, PlatformRefusalText.Refusal)] = [
            (.newIdentityKeysRefused("raw", payment: Self.notSent), .newIdentityKeys),
            (.documentTypeClosedToNewDocuments("raw", payment: Self.notSent), .documentTypeClosed),
            (.identityKeysUpdateRefused("key 5 is refused", payment: Self.notSent),
             .identityKeysUpdate(reason: "key 5 is refused")),
            (.newIdentityClassicalDashPayKeys(keyIds: [4, 5], networkVersion: 16, payment: Self.notSent),
             .classicalDashPayKeys),
            (.networkProtocolVersionUnsupported("raw", payment: Self.notSent), .networkVersionUnsupported),
        ]
        for (error, refusal) in cases {
            XCTAssertEqual(PlatformRefusalText.refusal(of: error), refusal)
            XCTAssertNotNil(PlatformRefusalText.message(for: error))
        }
    }

    func testShouldKeepRustsReasonForARefusedKeyUpdate() {
        let message = PlatformRefusalText.message(
            for: PlatformWalletError.identityKeysUpdateRefused("key 5 is refused", payment: Self.notSent))
        XCTAssertTrue(message?.contains("key 5 is refused") == true, message ?? "")
    }

    func testShouldWordARefusalPlatformNamesByItsConsensusCode() {
        let codes: [(UInt32, PlatformRefusalText.Refusal)] = [
            (10416, .documentTypeClosed),
            (10541, .classicalKeyNotAllowed),
            (10542, .temporaryKeyOutOfBounds),
            (40223, .temporaryKeyOutOfBounds),
            (10830, .platformAddressTypeRetired),
        ]
        for (code, refusal) in codes {
            XCTAssertEqual(PlatformRefusalText.refusal(of: consensus(code, payment: Self.notSent)), refusal)
            XCTAssertEqual(PlatformRefusalText.refusal(consensusCode: code), refusal)
        }
    }

    func testShouldSayNothingWasSentOnlyWhenRustClassedItSo() {
        let sentNothing = PlatformRefusalText.message(for: consensus(10830, payment: Self.notSent))
        XCTAssertTrue(sentNothing?.hasSuffix("Nothing was sent.") == true, sentNothing ?? "")
        for payment in [PlatformPaymentClass.maybeSent, nil] {
            let message = PlatformRefusalText.message(for: consensus(10830, payment: payment))
            XCTAssertNotNil(message)
            XCTAssertFalse(message?.contains("Nothing was sent.") == true, message ?? "")
        }
    }

    func testShouldKeepTheSdksTextForAnErrorItDoesNotWord() {
        let other = consensus(40722, payment: Self.notSent)
        XCTAssertNil(PlatformRefusalText.refusal(of: other))
        XCTAssertNil(PlatformRefusalText.message(for: other))
        XCTAssertEqual(PlatformRefusalText.describe(other), other.localizedDescription)
        XCTAssertEqual(PlatformRefusalText.detail(for: other), other.localizedDescription)
    }

    /// `PaymentFailure` states what was sent itself, so its detail is the
    /// wording alone.
    func testShouldGiveAPaymentFailureTheWordingWithoutTheSentSentence() {
        let error = consensus(10830, payment: Self.notSent)
        let failure = PaymentFailure(error)
        XCTAssertFalse(failure.detail.contains("Nothing was sent."), failure.detail)
        XCTAssertFalse(failure.detail.contains("raw rust text"), failure.detail)
        XCTAssertTrue(failure.message.hasPrefix("Nothing was sent."), failure.message)
    }
}
