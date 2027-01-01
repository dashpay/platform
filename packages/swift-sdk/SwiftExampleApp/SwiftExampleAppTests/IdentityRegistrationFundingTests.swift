import XCTest
@testable import SwiftExampleApp

/// The Core-funded amount the create-identity screen fills in from Rust's
/// minimum for the new identity's keys, and how it reads Rust's credits as
/// the duffs a lock holds.
final class IdentityRegistrationFundingTests: XCTestCase {

    /// The Core-funded amount the screen fills in is the default, or Rust's
    /// minimum for the keys when it is higher. Rust's figures: protocol
    /// version 16's six keys 601,351 duffs (601,350,070 credits, pinned by
    /// rs-platform-wallet's
    /// `should_pin_the_funding_minimum_of_the_six_keys_at_the_latest_protocol_version`;
    /// the same with or without the DashPay flag, as no pair is registered
    /// there); version 15's classical four 228,000, with the pair 241,000.
    func testThePrefillIsTheDefaultOrRustsMinimumWhicheverIsHigher() {
        XCTAssertEqual(IdentityRegistrationFunding.defaultCoreFundingDuffs, 50_000_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 601_351), 50_000_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 228_000), 50_000_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 241_000), 50_000_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 50_000_000), 50_000_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 0), 50_000_000)
        XCTAssertEqual(IdentityRegistrationFunding.prefillDuffs(minimumDuffs: 60_000_000), 60_000_000)
    }

    /// An account holding less than the filled-in 0.5 DASH is told to lower
    /// the amount, and one holding less than Rust's minimum that it cannot
    /// fund an identity. An amount the balance covers has no note.
    func testAnAmountAboveTheBalanceSaysWhatToDo() {
        func note(_ amount: UInt64, balance: UInt64, minimum: UInt64?) -> String? {
            IdentityRegistrationFunding.overBalanceNote(
                amountDuffs: amount, balanceDuffs: balance, minimumDuffs: minimum
            )
        }
        let lower = "This account holds 0.2 DASH, less than this amount. Enter a smaller amount."
        XCTAssertEqual(note(50_000_000, balance: 20_000_000, minimum: 601_351), lower)
        XCTAssertEqual(note(50_000_000, balance: 20_000_000, minimum: nil), lower)
        XCTAssertEqual(
            note(50_000_000, balance: 601_350, minimum: 601_351),
            "This account holds 0.0060135 DASH, less than the minimum for a new identity. "
                + "Add funds or pick another funding source."
        )
        XCTAssertNil(note(20_000_000, balance: 20_000_000, minimum: 601_351))
        XCTAssertNil(note(10_000_000, balance: 20_000_000, minimum: 601_351))
        // Below the minimum but covered: the footer's minimum explains that one.
        XCTAssertNil(note(100_000, balance: 500_000, minimum: 601_351))
    }

    /// Rust gives the minimum in credits; a lock holds duffs, so the credits
    /// round up to the smallest lock that holds them.
    func testRustsCreditsRoundUpToTheDuffsALockHolds() {
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 601_350_070), 601_351)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 601_351_000), 601_351)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 241_000_000), 241_000)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 999), 1)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: 0), 0)
        XCTAssertEqual(IdentityRegistrationFunding.duffs(roundingUpCredits: UInt64.max), UInt64.max / 1_000 + 1)
    }

    /// The amount filled in is exact to the duff, so the field parses back to
    /// the minimum and never to an amount below it.
    func testTheFilledInAmountIsExactToTheDuff() {
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 601_351), "0.00601351")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 50_000_000), "0.5")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 250_000), "0.0025")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 100_000_000), "1")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 123_456_789), "1.23456789")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 1), "0.00000001")
        XCTAssertEqual(IdentityRegistrationFunding.dashText(duffs: 0), "0")
        for duffs: UInt64 in [601_351, 250_000, 50_000_000, 1_234_561, 123_456_789] {
            let text = IdentityRegistrationFunding.dashText(duffs: duffs)
            let parsed = UInt64((Double(text)! * 100_000_000).rounded())
            XCTAssertEqual(parsed, duffs, text)
        }
    }
}
