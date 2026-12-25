import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the DashPay tab says and does for contact requests through a key
/// exchange (protocol version 16). Rust reads them and decides which keys an
/// identity lacks; the app only words the outcome and passes the keys on.
@MainActor
final class KeyExchangeContactRequestsTests: XCTestCase {
    private struct Refused: Error {}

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

    func testShouldAddExactlyTheKeysTheWalletGives() async throws {
        let keys = [
            ManagedPlatformWallet.IdentityPubkey(
                keyId: 4, keyType: .mlKem768EcdhP384, purpose: .decryption,
                securityLevel: .medium, pubkeyBytes: Data([1])),
            ManagedPlatformWallet.IdentityPubkey(
                keyId: 5, keyType: .ecdsaP384, purpose: .authentication,
                securityLevel: .medium, pubkeyBytes: Data([2])),
        ]
        var added: [[ManagedPlatformWallet.IdentityPubkey]] = []
        try await KeyExchangeKeysSetup.add(prePersist: { keys }, update: { added.append($0) })
        XCTAssertEqual(added, [keys])
    }

    /// No key given means none is needed: an update with no keys is refused.
    func testShouldSendNoUpdateWhenTheIdentityLacksNoKey() async throws {
        try await KeyExchangeKeysSetup.add(
            prePersist: { [] }, update: { _ in XCTFail("nothing to add") })
    }

    func testShouldSendNoUpdateWhenTheKeysCouldNotBeStored() async {
        do {
            try await KeyExchangeKeysSetup.add(
                prePersist: { throw Refused() }, update: { _ in XCTFail("no key was stored") })
            XCTFail("the failure is passed on")
        } catch {
            XCTAssertTrue(error is Refused)
        }
    }
}
