import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// What the masternode screens derive on their own around the SDK's calls.
final class MasternodeCreditsTests: XCTestCase {
    private let wireHash = Data((0..<32).map { UInt8($0) })

    private let amounts = IdentityWithdrawalAmounts(
        minimum: 28_360_000, maximum: 1_600_000_000, feeReserve: 400_000_000)
    private let nothingToWithdraw = IdentityWithdrawalAmounts(
        minimum: 28_360_000, maximum: nil, feeReserve: 400_000_000)

    func testShouldOfferOnlyTheAmountsTheSDKSaysCanBeWithdrawn() {
        for offered: UInt64 in [28_360_000, 1_600_000_000] {
            XCTAssertEqual(MasternodeCredits.withdrawable(offered, within: amounts), offered)
        }
        for refused: UInt64? in [nil, 0, 28_359_999, 1_600_000_001] {
            XCTAssertNil(MasternodeCredits.withdrawable(refused, within: amounts))
        }
        XCTAssertNil(MasternodeCredits.withdrawable(28_360_000, within: nothingToWithdraw))
        XCTAssertNil(MasternodeCredits.withdrawable(28_360_000, within: nil))
    }

    func testShouldNameTheAmountsThatCanBeWithdrawn() {
        XCTAssertEqual(
            MasternodeCredits.amountNote(amounts),
            "Enter an amount from 0.0002836 DASH to 0.016 DASH.")
        XCTAssertEqual(
            MasternodeCredits.amountNote(nothingToWithdraw),
            "The balance is too small to withdraw. It has to cover the smallest withdrawal, "
                + "0.0002836 DASH, and 0.004 DASH for the fee.")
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
