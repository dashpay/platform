import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// The keys for contact requests the DashPay tab offers to add to an identity.
/// Rust decides which it lacks; the app offers one kind at a time and passes
/// the keys on.
@MainActor
final class DashPayKeysTests: XCTestCase {
    private struct Refused: Error {}

    private func answers(classical: Bool?, keyExchange: Bool?) -> DashPayKeysAnswers {
        var answers = DashPayKeysAnswers()
        answers.record(classical, for: .classical)
        answers.record(keyExchange, for: .keyExchange)
        return answers
    }

    /// The wallet gives both kinds the same key ids until one update landed.
    func testShouldOfferTheClassicalKeysFirstWhenBothKindsAreMissing() {
        XCTAssertEqual(answers(classical: true, keyExchange: true).offered, .classical)
        XCTAssertEqual(answers(classical: true, keyExchange: false).offered, .classical)
    }

    func testShouldOfferTheKeyExchangeKeysOnceTheClassicalOnesAreNotMissing() {
        XCTAssertEqual(answers(classical: false, keyExchange: true).offered, .keyExchange)

        var added = answers(classical: true, keyExchange: true)
        added.record(false, for: .classical)
        XCTAssertEqual(added.offered, .keyExchange)
    }

    func testShouldOfferNothingWhenNoKeyIsMissingOrNothingIsKnown() {
        XCTAssertNil(answers(classical: false, keyExchange: false).offered)
        XCTAssertNil(answers(classical: false, keyExchange: nil).offered)
        XCTAssertNil(DashPayKeysAnswers().offered)
    }

    /// Without the answer on the classical keys it is not known which comes first.
    func testShouldNotOfferTheKeyExchangeKeysBeforeTheClassicalAnswer() {
        XCTAssertNil(answers(classical: nil, keyExchange: true).offered)
    }

    func testShouldKeepTheLastAnswerWhenAReadFails() {
        var read = answers(classical: true, keyExchange: true)
        read.record(nil, for: .classical)
        XCTAssertEqual(read.offered, .classical)

        read.record(false, for: .classical)
        read.record(nil, for: .classical)
        read.record(nil, for: .keyExchange)
        XCTAssertEqual(read.offered, .keyExchange)
    }

    func testShouldWordAndIdentifyEachKindApart() {
        XCTAssertEqual(DashPayKeysKind.classical.title, "Turn on contact requests")
        XCTAssertEqual(DashPayKeysKind.classical.identifierPrefix, "dashpay.classicalKeys")
        XCTAssertEqual(DashPayKeysKind.keyExchange.title, "Get ready for private key exchanges")
        XCTAssertEqual(DashPayKeysKind.keyExchange.identifierPrefix, "dashpay.keyExchangeKeys")
    }

    func testShouldAddExactlyTheKeysTheWalletGives() async throws {
        let keys = [
            ManagedPlatformWallet.IdentityPubkey(
                keyId: 6, keyType: .ecdsaSecp256k1, purpose: .encryption,
                securityLevel: .medium, pubkeyBytes: Data([1])),
            ManagedPlatformWallet.IdentityPubkey(
                keyId: 7, keyType: .ecdsaSecp256k1, purpose: .decryption,
                securityLevel: .medium, pubkeyBytes: Data([2])),
        ]
        var added: [[ManagedPlatformWallet.IdentityPubkey]] = []
        try await DashPayKeysSetup.add(prePersist: { keys }, update: { added.append($0) })
        XCTAssertEqual(added, [keys])
    }

    /// No key given means none is needed: an update with no keys is refused.
    func testShouldSendNoUpdateWhenTheIdentityLacksNoKey() async throws {
        try await DashPayKeysSetup.add(
            prePersist: { [] }, update: { _ in XCTFail("nothing to add") })
    }

    func testShouldSendNoUpdateWhenTheKeysCouldNotBeStored() async {
        do {
            try await DashPayKeysSetup.add(
                prePersist: { throw Refused() }, update: { _ in XCTFail("no key was stored") })
            XCTFail("the failure is passed on")
        } catch {
            XCTAssertTrue(error is Refused)
        }
    }
}
