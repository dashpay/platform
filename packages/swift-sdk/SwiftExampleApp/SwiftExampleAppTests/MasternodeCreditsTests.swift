import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// What the masternode screens derive on their own around the SDK's calls.
final class MasternodeCreditsTests: XCTestCase {
    private let wireHash = Data((0..<32).map { UInt8($0) })

    func testShouldKeepTheFeeHeadroomBackFromTheDefaultWithdrawal() {
        let headroom = MasternodeCredits.feeHeadroomCredits
        XCTAssertEqual(MasternodeCredits.defaultWithdrawal(ofBalance: headroom + 7), 7)
        XCTAssertEqual(MasternodeCredits.defaultWithdrawal(ofBalance: headroom), 0)
        XCTAssertEqual(MasternodeCredits.defaultWithdrawal(ofBalance: 0), 0)
    }

    func testShouldReadTheBalanceOfTheDisplayOrderIdentity() {
        XCTAssertEqual(
            MasternodeCredits.identityId(proTxHash: wireHash), Data(wireHash.reversed()))
    }

    func testShouldShowTheProTxHashInDisplayOrder() {
        XCTAssertTrue(MasternodeDisplay.proTxHashHex(wireHash).hasPrefix("1f1e1d"))
        XCTAssertEqual(MasternodeDisplay.proTxHashShort(wireHash), "1f1e1d…020100")
    }

    func testShouldTellAnAbsentIdentityFromAFailedBalanceRead() {
        // The wording of the error must not matter, only its case.
        XCTAssertEqual(
            MasternodeCredits.balanceErrorText(for: SDKError.notFound("x")),
            "This masternode has no Platform identity yet.")
        for other in [SDKError.networkError("host not found"), .internalError("no identity")] {
            XCTAssertEqual(
                MasternodeCredits.balanceErrorText(for: other),
                "Couldn't fetch balance (network error). Try Refresh.")
        }
    }

    func testShouldRefuseOnlyAKeyThatDoesNotMatchItsRole() {
        XCTAssertNil(MasternodeCredits.keyRefusalText(.matches, role: .owner))
        XCTAssertNil(MasternodeCredits.keyRefusalText(.unverifiable, role: .owner))
        XCTAssertEqual(
            MasternodeCredits.keyRefusalText(.doesNotMatch, role: .owner),
            "This key is not the masternode's owner key. Nothing was sent.")
        XCTAssertEqual(
            MasternodeCredits.keyRefusalText(.doesNotMatch, role: .ownerPayout),
            "This key is not the masternode's payout address key. Nothing was sent.")
    }

    func testShouldSayNothingWasSentWhenTheKeyCheckFails() {
        let text = MasternodeCredits.keyCheckFailedText(
            for: PlatformWalletError.invalidParameter("not a valid private key"))
        XCTAssertTrue(text.hasPrefix("Nothing was sent. "))
        XCTAssertTrue(text.contains("not a valid private key"))
    }

    func testShouldHoldAndSayRefreshAfterAnUnconfirmedWithdrawal() {
        let error = PlatformWalletError.masternodeWithdrawalUnconfirmed("timeout")
        XCTAssertTrue(PaymentFailure.holdsSubmission(after: error))
        let text = MasternodeCredits.unconfirmedText(for: error)
        XCTAssertTrue(text.contains("Refresh the balance before trying again."))
        XCTAssertTrue(text.contains("timeout"))
    }
}
