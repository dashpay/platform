import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

final class GiveUpNamePresentationTests: XCTestCase {
    func testProtocolVersionRefusalReadsAsNotAvailableWithTheSDKMessage() {
        let message = "broadcast_state_transition needs Platform protocol version 15 for deleting "
            + "or tombstoning a DPNS name; the network is proven at protocol version 14"
        XCTAssertEqual(
            GiveUpNameUI.loadFailure(PlatformWalletError.protocolVersionNotActive(message)),
            .notAvailable(message)
        )
        // Rust classes this refusal `.notSent`; the class is what lets the form go.
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        guard case .failed(let submitted) = GiveUpNameUI.submitFailure(
            PlatformWalletError.protocolVersionNotActive(message, payment: notSent)
        ) else {
            return XCTFail("Expected a failure message")
        }
        XCTAssertTrue(submitted.hasPrefix("Not available on this network yet."))
    }

    func testPinnedSdkRefusalAsksForAnAppUpdateNotARetry() {
        let message = "broadcast_state_transition needs Platform protocol version 15 for deleting "
            + "or tombstoning a DPNS name; this SDK is pinned to an earlier protocol version"
        XCTAssertEqual(
            GiveUpNameUI.loadFailure(PlatformWalletError.sdkPinnedBelowProtocolVersion(message)),
            .sdkPinned(message)
        )
    }

    func testUnconfirmedGiveUpOffersNothingMore() {
        XCTAssertEqual(
            GiveUpNameUI.submitFailure(
                PlatformWalletError.transactionBroadcastUnconfirmed("no result in time")
            ),
            .unconfirmed("no result in time")
        )
        // Any failure Rust classed as maybe sent, whatever its case
        XCTAssertEqual(
            GiveUpNameUI.submitFailure(
                PlatformWalletError.walletOperation("no confirmed state", payment: .maybeSent)
            ),
            .unconfirmed("no confirmed state")
        )
        // No class (a paid call's result Rust could not hand back): held too
        XCTAssertEqual(
            GiveUpNameUI.submitFailure(PlatformWalletError.serialization("no receipt")),
            .unconfirmed("no receipt")
        )
        // Reopened while the earlier give-up is unresolved: Rust refuses the read the same way
        XCTAssertEqual(
            GiveUpNameUI.loadFailure(
                PlatformWalletError.transactionBroadcastUnconfirmed("an earlier give-up is unconfirmed")
            ),
            .unconfirmed("an earlier give-up is unconfirmed")
        )
    }

    func testOtherLoadErrorsAreShownForRetry() {
        guard case .failed(let message) = GiveUpNameUI.loadFailure(
            PlatformWalletError.notFound("DPNS name \"alice\" not found")
        ) else {
            return XCTFail("Expected a retryable failure")
        }
        XCTAssertTrue(message.contains("alice"))

        // Rust classes a signer's missing key `.notSent` (nothing was signed).
        let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)
        guard case .failed(let signing) = GiveUpNameUI.submitFailure(
            PlatformWalletError.signingKeyUnavailable("key 3 is watch-only", payment: notSent)
        ) else {
            return XCTFail("Expected a failure message")
        }
        XCTAssertTrue(signing.contains("signing key is unavailable"))
    }

    func testMainNameMatchesTheNormalizedPickOnly() {
        XCTAssertTrue(GiveUpNameUI.isMainName("Alice", mainDpnsName: "alice"))
        XCTAssertTrue(GiveUpNameUI.isMainName("alice", mainDpnsName: "Alice"))
        // The SDK's rule: the homograph-safe label, with or without ".dash"
        XCTAssertTrue(GiveUpNameUI.isMainName("Alice", mainDpnsName: "a11ce.dash"))
        XCTAssertFalse(GiveUpNameUI.isMainName("Alice", mainDpnsName: "bob"))
        XCTAssertFalse(GiveUpNameUI.isMainName("Alice", mainDpnsName: nil))
        XCTAssertFalse(GiveUpNameUI.isMainName("Alice", mainDpnsName: ""))
        // A string the SDK refuses (a NUL) is not the main name
        XCTAssertFalse(GiveUpNameUI.isMainName("alice", mainDpnsName: "alice\u{0}bob"))
    }

    func testTombstoneWordingStatesItIsPermanent() {
        XCTAssertTrue(GiveUpNameUI.tombstoneConfirmation(name: "alice").hasPrefix("This is permanent."))
        XCTAssertTrue(GiveUpNameUI.tombstoneExplanation.contains("nobody can undo it"))
        XCTAssertTrue(GiveUpNameUI.deleteExplanation.contains("someone else"))
    }
}
