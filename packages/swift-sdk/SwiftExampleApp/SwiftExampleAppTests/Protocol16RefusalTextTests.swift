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
        let text = "raw rust text\n\nConsensus error code: 40722"
        XCTAssertEqual(PlatformRefusalText.describe(other), text)
        XCTAssertEqual(PlatformRefusalText.detail(for: other), text)
        XCTAssertEqual(PlatformRefusalText.ownDescription(of: other), text)
    }

    /// The code names the rule and says nothing about whether the request
    /// was sent, so every class shows it, as the last line and once.
    func testShouldEndWithTheConsensusCodeWhateverThePaymentClassIs() {
        for payment in [PlatformPaymentClass.maybeSent, Self.notSent, nil] {
            for code: UInt32 in [10246, 40156, 10830] {
                let error = consensus(code, payment: payment)
                for text in [
                    PlatformRefusalText.describe(error),
                    PlatformRefusalText.detail(for: error),
                    PlatformRefusalText.ownDescription(of: error),
                    PaymentFailure(error).message,
                ] {
                    XCTAssertTrue(text.hasSuffix("\n\nConsensus error code: \(code)"), text)
                    XCTAssertEqual(text.components(separatedBy: "Consensus error code:").count, 2, text)
                }
            }
        }
    }

    func testShouldNotRepeatACodeTheTextAlreadyEndsWith() {
        let text = "refused\n\nConsensus error code: 10246"
        let error = PlatformWalletError.consensusRejection(
            PlatformConsensusError(code: 10246, kind: .basic), text, payment: .maybeSent)
        XCTAssertEqual(PlatformRefusalText.describe(error), text)
        XCTAssertEqual(PlatformRefusalText.detail(for: error), text)
        XCTAssertEqual(PlatformRefusalText.ownDescription(of: error), text)
    }

    func testShouldShowTheCodeOfAnSdkErrorPlatformRefused() {
        let error = SDKError.consensusRejection(PlatformConsensusError(code: 40156, kind: .state), "raw")
        let text = "Rejected by Platform: raw\n\nConsensus error code: 40156"
        XCTAssertEqual(PlatformRefusalText.describe(error), text)
        XCTAssertEqual(PlatformRefusalText.detail(for: error), text)
        XCTAssertEqual(PlatformRefusalText.ownDescription(of: error), text)
    }

    func testShouldShowNoCodeForAnErrorWithoutOne() {
        let errors: [Error] = [
            PlatformWalletError.walletOperation("lost", payment: .maybeSent),
            PlatformWalletError.documentTypeClosedToNewDocuments("raw", payment: Self.notSent),
            SDKError.timeout("late"),
            CocoaError(.fileNoSuchFile),
        ]
        for error in errors {
            for text in [
                PlatformRefusalText.describe(error),
                PlatformRefusalText.detail(for: error),
                PlatformRefusalText.ownDescription(of: error),
            ] {
                XCTAssertFalse(text.contains("Consensus error code"), text)
            }
            XCTAssertEqual(PlatformRefusalText.ownDescription(of: error), error.localizedDescription)
        }
    }

    /// `message(for:)` stays the wording alone; the code follows it in the
    /// texts a screen shows.
    func testShouldKeepTheWordingBeforeTheCode() throws {
        for payment in [PlatformPaymentClass.maybeSent, Self.notSent, nil] {
            let error = consensus(10830, payment: payment)
            let wording = try XCTUnwrap(PlatformRefusalText.message(for: error))
            XCTAssertFalse(wording.contains("Consensus error code"), wording)
            XCTAssertEqual(PlatformRefusalText.describe(error), "\(wording)\n\nConsensus error code: 10830")
        }
    }

    /// A document write shows Platform's own message, which names the
    /// document type the wording leaves out.
    func testShouldKeepPlatformsMessageInTheErrorsOwnDescription() {
        XCTAssertEqual(
            PlatformRefusalText.ownDescription(of: consensus(10416, payment: Self.notSent)),
            "raw rust text\n\nConsensus error code: 10416")
    }

    func testShouldAddARefusalToAnInstructionOnlyWhenThereIsOne() {
        XCTAssertEqual(
            PlatformRefusalText.instruction("Read it again.", withRefusalOf: consensus(40156, payment: .maybeSent)),
            "Read it again.\n\nraw rust text\n\nConsensus error code: 40156")
        XCTAssertEqual(
            PlatformRefusalText.instruction(
                "Read it again.", withRefusalOf: PlatformWalletError.walletOperation("lost", payment: .maybeSent)),
            "Read it again.")
    }

    /// An error Rust marked as Platform's refusal starts its texts with the
    /// refusal note, before its message and code, and a screen's "outcome
    /// unknown" instruction gives way to it. `detail(for:)` leaves the note to
    /// `PaymentFailure`, which states the class itself. The marker is read
    /// from the class, never derived from the code.
    func testShouldStartTheTextsOfAnErrorRustMarkedWithTheRefusalNote() {
        let marked = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false, isPlatformRefusal: true)
        let error = consensus(40156, payment: marked)
        let text = "Platform refused this. Check before trying again.\nraw rust text\n\nConsensus error code: 40156"
        XCTAssertTrue(PlatformRefusalText.isPlatformRefusal(error))
        XCTAssertEqual(PlatformRefusalText.describe(error), text)
        XCTAssertEqual(PlatformRefusalText.ownDescription(of: error), text)
        XCTAssertEqual(PlatformRefusalText.instruction("Read it again.", withRefusalOf: error), text)
        XCTAssertEqual(PlatformRefusalText.detail(for: error), "raw rust text\n\nConsensus error code: 40156")
        XCTAssertEqual(
            PlatformRefusalText.maybeSentNote("It may have gone through.", for: error),
            PlatformRefusalText.platformRefusalNote)

        let unmarked = consensus(40156, payment: .maybeSent)
        XCTAssertFalse(PlatformRefusalText.isPlatformRefusal(unmarked))
        XCTAssertEqual(
            PlatformRefusalText.maybeSentNote("It may have gone through.", for: unmarked),
            "It may have gone through.")
        XCTAssertFalse(PlatformRefusalText.describe(unmarked).contains("Platform refused this"))

        // A typed case keeps no consensus code on Swift; it still says
        // Platform refused it.
        let typed = PlatformWalletError.addressNonceMismatch("nonce moved", payment: marked)
        XCTAssertEqual(
            PlatformRefusalText.ownDescription(of: typed),
            "Platform refused this. Check before trying again.\n\(typed.localizedDescription)")
    }

    /// The whole text of a screen whose submission may have gone through:
    /// its own note, or the refusal note alone when Rust marked the error,
    /// then the error's text and code once.
    func testShouldReplaceAScreensOwnMaybeSentTextForARefusal() {
        let note = "The update may have been sent, and its result is not confirmed."
        let marked = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false, isPlatformRefusal: true)
        for code: UInt32 in [10603, 40706] {
            let details = "\n\nraw rust text\n\nConsensus error code: \(code)"
            let refused = consensus(code, payment: marked)
            XCTAssertEqual(
                PlatformRefusalText.maybeSentMessage(note, for: refused),
                "Platform refused this. Check before trying again." + details)
            XCTAssertTrue(PaymentFailure.holdsSubmission(after: refused), "the hold stays")

            XCTAssertEqual(
                PlatformRefusalText.maybeSentMessage(note, for: consensus(code, payment: .maybeSent)),
                note + details)
        }
        let lost = PlatformWalletError.walletOperation("lost", payment: .maybeSent)
        XCTAssertEqual(
            PlatformRefusalText.maybeSentMessage(note, for: lost), "\(note)\n\n\(lost.localizedDescription)")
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
