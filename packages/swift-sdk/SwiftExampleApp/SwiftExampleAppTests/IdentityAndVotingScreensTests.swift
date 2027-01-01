import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// The words and inputs of the identity, name contest, switch and index-only
/// delete screens.
@MainActor
final class IdentityAndVotingScreensTests: XCTestCase {
    private let id = Data(repeating: 7, count: 32)

    // MARK: Bounds of an Authentication key

    func testShouldBindAnAuthenticationKeyToAContractOrOneOfItsTypes() {
        let bound = AuthenticationKeyBound.contract
        XCTAssertNil(bound.bounds(contractId: nil, documentTypeName: "", groupId: ""))
        XCTAssertEqual(bound.bounds(contractId: id, documentTypeName: "", groupId: ""), .singleContract(id: id))
        XCTAssertEqual(
            bound.bounds(contractId: id, documentTypeName: "note", groupId: ""),
            .singleContractDocumentType(id: id, documentTypeName: "note"))
    }

    func testShouldBindAnAuthenticationKeyToAGroupByItsId() {
        let bound = AuthenticationKeyBound.contractGroup
        XCTAssertEqual(
            bound.bounds(contractId: nil, documentTypeName: "", groupId: " \(id.toBase58String()) "),
            .contractGroup(id: id))
        XCTAssertNil(bound.bounds(contractId: id, documentTypeName: "", groupId: "abc"))
    }

    func testShouldIgnoreAPickedContractWhenTheKeyIsNotBound() {
        XCTAssertNil(AuthenticationKeyBound.none.bounds(contractId: id, documentTypeName: "note", groupId: ""))
    }

    // MARK: Keys as Platform proves them

    func testShouldTakeTheExpiryFromTheProofAndNotFromTheClock() {
        // Long past on this device's clock, and not expired at the block time.
        XCTAssertEqual(
            ProvedIdentityKeyText.expiry(1, expiredAtProofTime: false).first, "Not expired at the block time")
        XCTAssertEqual(ProvedIdentityKeyText.expiry(1, expiredAtProofTime: true).first, "Expired at the block time")
        XCTAssertEqual(ProvedIdentityKeyText.expiry(nil, expiredAtProofTime: false), [])
    }

    // MARK: Name contests

    func testShouldNotInventAnEndTime() {
        let contest = DPNSContest(
            normalizedLabel: "a11ce", endTime: nil, hasWinner: false, abstainVotes: 0, lockVotes: 0, contenders: [])
        XCTAssertEqual(OpenNameContestText.end(contest), "Not known")
        XCTAssertEqual(OpenNameContestText.votes(1), "1 vote")
    }

    // MARK: Emergency switch

    private func flip(_ json: String) throws -> EmergencySwitchFlip {
        let decoder = JSONDecoder()
        return try decoder.decode(EmergencySwitchFlip.self, from: Data(json.utf8))
    }

    func testShouldNameTheNetworkWideEffectOfAFlip() {
        let text = EmergencySwitchVoteText.confirmation(flipped: true, switchTitle: "Stop X", network: "Testnet")
        XCTAssertTrue(text.contains("paused for the whole network"))
        XCTAssertTrue(text.contains("Testnet"))
    }

    func testShouldCountWithdrawnFlipsApart() throws {
        XCTAssertEqual(EmergencySwitchVoteText.count([], hasMore: false), "No evonode has voted on this switch")
        let flips = try [true, false, true].map {
            try flip(#"{"proTxHash":"aa","flipped":\#($0),"changes":2}"#)
        }
        XCTAssertEqual(EmergencySwitchVoteText.count(flips, hasMore: true), "2 flipped, 1 withdrawn, more to load")
    }

    // MARK: Delete by values

    func testShouldSeedTheDeleteWithTheDocumentsOwnValuesAndItsCreationTime() throws {
        let text = DeleteDocumentByValues.seed(from: [
            "$id": "x", "$ownerId": "y", "$revision": 1, "$createdAt": 1_700_000_000_123, "name": "n",
        ])
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any])
        XCTAssertEqual(Set(object.keys), ["name", "$createdAt"])
        XCTAssertEqual((object["$createdAt"] as? NSNumber)?.uint64Value, 1_700_000_000_123)
    }

    func testShouldHoldADeleteThatMayHaveBeenSentUntilItIsReleased() {
        let holds = DocumentDeleteHolds()
        XCTAssertFalse(holds.hold("a", after: PlatformWalletError.invalidParameter(
            "x", payment: .init(delivery: .notSent, isRetryable: false))))
        XCTAssertNil(holds.failures["a"])

        XCTAssertTrue(holds.hold("a", after: PlatformWalletError.transactionBroadcastUnconfirmed(
            "no answer", payment: .maybeSent)))
        XCTAssertNotNil(holds.failures["a"])
        XCTAssertNil(holds.failures["b"])
        holds.release("a")
        XCTAssertNil(holds.failures["a"])
    }

    func testShouldTellARefusedDeleteFromAnUncertainOne() {
        func text(isPlatformRefusal: Bool) -> String {
            DocumentDeleteHolds.text(PaymentFailure(
                payment: .init(delivery: .maybeSent, isRetryable: false, isPlatformRefusal: isPlatformRefusal),
                detail: "why"))
        }
        XCTAssertTrue(text(isPlatformRefusal: true).hasPrefix(PlatformRefusalText.platformRefusalNote))
        XCTAssertTrue(text(isPlatformRefusal: false).hasPrefix("The delete may have gone through."))
        XCTAssertTrue(text(isPlatformRefusal: true).hasSuffix("why"))
    }

    func testShouldTakeOnlyAnObjectAsValues() {
        XCTAssertTrue(DeleteDocumentByValues.isObject("{}"))
        XCTAssertFalse(DeleteDocumentByValues.isObject("[1]"))
        XCTAssertFalse(DeleteDocumentByValues.isObject("{"))
        XCTAssertEqual(DeleteDocumentByValues.seed(from: nil).filter { !$0.isWhitespace }, "{}")
    }
}
