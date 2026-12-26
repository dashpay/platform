import SwiftUI
import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// The keys for contact requests the DashPay tab offers to add to an identity.
/// Rust decides which it lacks; the app offers each kind and passes the keys on.
@MainActor
final class DashPayKeysTests: XCTestCase {
    private struct Refused: Error {}

    private func answers(classical: Bool?, keyExchange: Bool?) -> DashPayKeysAnswers {
        var answers = DashPayKeysAnswers()
        answers.record(classical, for: .classical)
        answers.record(keyExchange, for: .keyExchange)
        return answers
    }

    /// Neither kind needs the other, so an identity that lacks both can add
    /// either one.
    func testShouldOfferEachKindTheWalletSaidIsMissing() {
        XCTAssertEqual(answers(classical: true, keyExchange: true).missing, [.classical, .keyExchange])
        XCTAssertEqual(answers(classical: true, keyExchange: false).missing, [.classical])
        XCTAssertEqual(answers(classical: false, keyExchange: true).missing, [.keyExchange])
        XCTAssertEqual(answers(classical: false, keyExchange: false).missing, [])
    }

    func testShouldOfferOnlyWhatTheWalletAnswered() {
        XCTAssertEqual(answers(classical: nil, keyExchange: true).missing, [.keyExchange])
        XCTAssertEqual(answers(classical: true, keyExchange: nil).missing, [.classical])
        XCTAssertEqual(DashPayKeysAnswers().missing, [])
    }

    func testShouldKeepTheLastAnswerWhenAReadFails() {
        var read = answers(classical: true, keyExchange: true)
        read.record(nil, for: .classical)
        XCTAssertEqual(read.missing, [.classical, .keyExchange])

        read.record(false, for: .classical)
        read.record(nil, for: .classical)
        read.record(nil, for: .keyExchange)
        XCTAssertEqual(read.missing, [.keyExchange])
    }

    func testShouldWordAndIdentifyEachKindApart() {
        XCTAssertEqual(DashPayKeysKind.classical.title, "Add contact request keys")
        XCTAssertEqual(DashPayKeysKind.classical.identifierPrefix, "dashpay.classicalKeys")
        XCTAssertEqual(DashPayKeysKind.keyExchange.title, "Get ready for private key exchanges")
        XCTAssertEqual(DashPayKeysKind.keyExchange.identifierPrefix, "dashpay.keyExchangeKeys")
    }

    /// The older pair turns contact requests on only for an identity that sends
    /// none without it.
    func testShouldSayWhatTheOlderKeysAddByWhatTheIdentityCanSend() {
        for (route, sends) in [
            (ContactRequestRoute.keyExchange, true), (.classical, false),
            (.keyExchangeKeysMissing, false), (.classicalKeysMissing, false),
        ] {
            var answers = DashPayKeysAnswers()
            answers.record(route: route)
            XCTAssertEqual(answers.sendsThroughKeyExchange, sends, "\(route)")
            answers.record(route: nil)
            XCTAssertEqual(answers.sendsThroughKeyExchange, sends, "a failed read keeps the answer")
        }
        XCTAssertFalse(DashPayKeysAnswers().sendsThroughKeyExchange)

        let adds = DashPayKeysKind.classical.message(sendsThroughKeyExchange: true)
        XCTAssertTrue(adds.contains("already work") && adds.contains("Core chain"), adds)
        XCTAssertFalse(adds.contains("lacks"), adds)
        let turnsOn = DashPayKeysKind.classical.message(sendsThroughKeyExchange: false)
        XCTAssertTrue(turnsOn.contains("lacks keys it needs to send and receive"), turnsOn)
        XCTAssertEqual(
            DashPayKeysKind.keyExchange.message(sendsThroughKeyExchange: true),
            DashPayKeysKind.keyExchange.message(sendsThroughKeyExchange: false))
    }

    /// The longest text shows whole at the default text size.
    func testShouldShowTheCardOfTheOlderKeysWhole() {
        let area = height(of: cards([.classical], size: .large, sendsThroughKeyExchange: true))
        XCTAssertLessThan(area, DashPayKeysCardsArea<EmptyView>.maxHeight)
    }

    /// The tab's header does not scroll: the cards may not push the contacts
    /// and requests away, whatever the text size.
    func testShouldKeepTheCardsWithinTheirHeightAtEveryTextSize() {
        let limit = DashPayKeysCardsArea<EmptyView>.maxHeight
        for size in [DynamicTypeSize.large, .xxxLarge, .accessibility5] {
            for kinds in [[DashPayKeysKind.classical], DashPayKeysKind.allCases] {
                let shown = height(of: cards(kinds, size: size))
                XCTAssertGreaterThan(shown, 0, "\(size), \(kinds)")
                XCTAssertLessThanOrEqual(shown, limit, "\(size), \(kinds)")
            }
        }
    }

    /// At the default text size both cards show whole, with nothing to scroll.
    func testShouldShowBothCardsWholeAtTheDefaultTextSize() {
        let area = height(of: cards(DashPayKeysKind.allCases, size: .large))
        XCTAssertLessThan(area, DashPayKeysCardsArea<EmptyView>.maxHeight)
    }

    private func cards(
        _ kinds: [DashPayKeysKind], size: DynamicTypeSize, sendsThroughKeyExchange: Bool = false
    ) -> some View {
        DashPayKeysCardsArea {
            ForEach(kinds, id: \.self) { kind in
                DashPayKeysCardContent(
                    kind: kind, sendsThroughKeyExchange: sendsThroughKeyExchange,
                    isCompact: kinds.count > 1, isAdding: false, canAdd: true,
                    errorMessage: nil, onAdd: {})
            }
        }
        .dynamicTypeSize(size)
    }

    private func height(of view: some View) -> CGFloat {
        UIHostingController(rootView: view)
            .sizeThatFits(in: CGSize(width: 375, height: CGFloat.greatestFiniteMagnitude)).height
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
