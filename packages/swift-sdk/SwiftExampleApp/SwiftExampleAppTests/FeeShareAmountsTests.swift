import XCTest
@testable import SwiftExampleApp

/// Pins what the fee share forms read from their text fields. The forms only
/// turn text into the numbers the SDK takes: nothing here says what a number
/// may be, which is Rust's and Platform's to judge.
final class FeeShareAmountsTests: XCTestCase {

    func testShouldReadSharesAsAWholeNumberOf32Bits() {
        XCTAssertEqual(FeeShareAmounts.shares("100000"), 100_000)
        XCTAssertEqual(FeeShareAmounts.shares(" 1,000,000 "), 1_000_000)
        XCTAssertEqual(FeeShareAmounts.shares("4294967295"), UInt32.max)
        for text in ["", "abc", "-1", "1.5", "4294967296"] {
            XCTAssertNil(FeeShareAmounts.shares(text), text)
        }
    }

    /// The form does not refuse numbers Rust refuses: 0 shares and more
    /// shares than a contract can have are passed on, and Rust answers.
    func testShouldNotJudgeANumberOfShares() {
        XCTAssertEqual(FeeShareAmounts.shares("0"), 0)
        XCTAssertEqual(FeeShareAmounts.shares("1000001"), 1_000_001)
        XCTAssertEqual(FeeShareAmounts.credits("0"), 0)
    }

    func testShouldReadCreditsUpToTheLastValue64BitsHold() {
        XCTAssertEqual(FeeShareAmounts.credits("1000"), 1_000)
        XCTAssertEqual(FeeShareAmounts.credits("18_446_744_073_709_551_615"), UInt64.max)
        for text in ["", "ten", "-5", "0.5", "18446744073709551616"] {
            XCTAssertNil(FeeShareAmounts.credits(text), text)
        }
    }

    /// The hint beside a purchase's total: the cost at the price shown, and
    /// nothing when 64 bits do not hold it.
    func testShouldShowTheCostAtThePriceShownOrNothingWhenItOverflows() {
        XCTAssertEqual(FeeShareAmounts.cost(shares: 50_000, pricePerShare: 1_000), 50_000_000)
        XCTAssertEqual(FeeShareAmounts.cost(shares: 0, pricePerShare: .max), 0)
        XCTAssertEqual(FeeShareAmounts.cost(shares: 1, pricePerShare: .max), .max)
        XCTAssertNil(FeeShareAmounts.cost(shares: 2, pricePerShare: .max))
    }

    /// Two wallets can hold one identity: the wallet is part of an actor's id.
    func testShouldTellTheSameIdentityInTwoWalletsApart() {
        let identity = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"
        let first = FeeShareActor(identityIdBase58: identity, walletId: Data([0x01, 0xAB]))
        let second = FeeShareActor(identityIdBase58: identity, walletId: Data([0x02, 0xAB]))
        XCTAssertNotEqual(first.id, second.id)
        XCTAssertEqual(first.id, "\(identity).01ab")
    }

    func testShouldNameEachRequest() {
        let id = Data(repeating: 7, count: 32)
        XCTAssertEqual(FeeShareRequest.claim.title, "Claim")
        XCTAssertEqual(FeeShareRequest.transfer(recipientId: id, shares: 1).title, "Transfer")
        XCTAssertEqual(FeeShareRequest.offer(shares: 1, pricePerShare: 1).title, "Offer")
        XCTAssertEqual(FeeShareRequest.withdrawOffer.title, "Withdraw offer")
        XCTAssertEqual(
            FeeShareRequest.purchase(sellerId: id, shares: 1, totalAgreedPrice: 1).title, "Purchase")
    }
}
