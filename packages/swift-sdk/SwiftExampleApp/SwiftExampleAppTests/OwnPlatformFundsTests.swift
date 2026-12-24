import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the screens show for a Platform payment account over both address
/// types, and what Receive → Platform shows for Rust's answer, without a
/// network. Which addresses a spend draws from and which type the network
/// credits are Rust's rules and are tested there.
final class OwnPlatformFundsTests: XCTestCase {
    func testShouldSumBothAddressTypesPerAccount() {
        let funds = OwnPlatformFunds.byAccount(
            classical: [(0, 100), (0, 50), (1, 7)],
            postQuantum: [(0, 1_000), (2, 9)])
        XCTAssertEqual(funds[0], PlatformAccountFunds(accountIndex: 0, classical: 150, postQuantum: 1_000))
        XCTAssertEqual(funds[0]?.total, 1_150)
        XCTAssertEqual(funds[1], PlatformAccountFunds(accountIndex: 1, classical: 7, postQuantum: 0))
        XCTAssertEqual(funds[2], PlatformAccountFunds(accountIndex: 2, classical: 0, postQuantum: 9))
    }

    /// An account whose credits are all on post-quantum addresses is still
    /// an account with funds.
    func testShouldOfferAnAccountThatHoldsOnlyPostQuantumCredits() {
        let funds = OwnPlatformFunds.byAccount(classical: [(0, 0)], postQuantum: [(0, 500)])
        XCTAssertEqual(funds[0]?.total, 500)
    }

    func testShouldSaturateInsteadOfOverflowing() {
        let funds = OwnPlatformFunds.byAccount(
            classical: [(0, .max), (0, 1)], postQuantum: [(0, 5)])
        XCTAssertEqual(funds[0]?.classical, .max)
        XCTAssertEqual(funds[0]?.total, .max)
    }

    func testShouldShowThePostQuantumAddressWithTheClassicalOneRetired() {
        let shown = PlatformReceiveAddress.resolved(
            recipient: .postQuantum("tdash1q…"), classicalAddress: "tdash1k…")
        XCTAssertEqual(shown, .postQuantum(address: "tdash1q…", retired: "tdash1k…"))
        XCTAssertEqual(shown.address, "tdash1q…")
        XCTAssertEqual(shown.retiredAddress, "tdash1k…")
        XCTAssertFalse(shown.isClassical)
    }

    func testShouldShowTheClassicalAddressWhereRustSaysTheNetworkHasNoPostQuantumOnes() {
        let shown = PlatformReceiveAddress.resolved(recipient: .classical, classicalAddress: "tdash1k…")
        XCTAssertEqual(shown, .classical(address: "tdash1k…"))
        XCTAssertNil(shown.retiredAddress)
        XCTAssertTrue(shown.isClassical)
    }

    /// Nothing says the network would credit the classical address then.
    func testShouldNotFallBackToTheClassicalAddressWhenRustOfferedNoPostQuantumOne() {
        let shown = PlatformReceiveAddress.resolved(
            recipient: .unavailable(message: "no unused address", canDerive: true),
            classicalAddress: "tdash1k…")
        XCTAssertNil(shown.address)
        XCTAssertNil(shown.retiredAddress)
        XCTAssertTrue(shown.notice.contains("no unused address"), shown.notice)
    }

    func testShouldShowNoAddressWhileRustHasNotAnswered() {
        let shown = PlatformReceiveAddress.resolved(recipient: .asking, classicalAddress: "tdash1k…")
        XCTAssertTrue(shown.isAsking)
        XCTAssertNil(shown.address)
    }

    func testShouldSayWhenTheWalletHasNoClassicalAddressEither() {
        let shown = PlatformReceiveAddress.resolved(recipient: .classical, classicalAddress: nil)
        XCTAssertEqual(shown, .unavailable(notice: PlatformReceiveAddress.noClassicalAddressNotice))
    }

    func testShouldCarryRustsAnswerOverToTheAddressText() {
        struct Address: Equatable { let text: String }
        XCTAssertEqual(
            OwnFundingRecipient<Address>.postQuantum(Address(text: "a")).map(\.text), .postQuantum("a"))
        XCTAssertEqual(OwnFundingRecipient<Address>.classical.map(\.text), .classical)
        XCTAssertEqual(OwnFundingRecipient<Address>.asking.map(\.text), .asking)
        XCTAssertEqual(
            OwnFundingRecipient<Address>.unavailable(message: "m", canDerive: false).map(\.text),
            .unavailable(message: "m", canDerive: false))
    }
}
