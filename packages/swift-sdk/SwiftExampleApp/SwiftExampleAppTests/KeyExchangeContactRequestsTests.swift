import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the DashPay tab says of reading contact requests through a key exchange
/// (protocol version 16). Rust reads them; the app only words the outcome.
@MainActor
final class KeyExchangeContactRequestsTests: XCTestCase {
    func testShouldStayQuietWhenTheNetworkHasNoKeyExchangesYet() {
        XCTAssertNil(KeyExchangeContactRefreshNotice.notice(
            for: PlatformWalletError.protocolVersionNotActive("needs protocol version 16")))
    }

    func testShouldSayWhyAReadFailed() {
        let error = PlatformWalletError.walletOperation("no node answered")
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(for: error),
            "Contact requests could not be read: \(error.localizedDescription)")
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                for: PlatformWalletError.sdkPinnedBelowProtocolVersion("pinned")),
            ContactRequestSubmissionOutcome.sdkPinnedMessage)
    }

    func testShouldTellTheUserOnlyWhatTheyCanActOn() {
        XCTAssertNil(KeyExchangeContactRefreshNotice.notice(
            secureStoreLocked: false, unpersistedIdentityCount: 0))
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked: false, unpersistedIdentityCount: 1),
            "Contact requests for 1 identity were read but not saved. Pull to refresh again.")
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked: true, unpersistedIdentityCount: 1),
            KeyExchangeContactRefreshNotice.secureStoreLockedMessage)
    }
}
