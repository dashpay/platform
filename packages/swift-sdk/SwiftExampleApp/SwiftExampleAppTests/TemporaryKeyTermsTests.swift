import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// `LoginKeyTermOptions` and `TemporaryKeyBoundsText`: the bounds Rust
/// reports for a temporary classical key, turned into the terms on offer and
/// the sentence that states them.
final class TemporaryKeyTermsTests: XCTestCase {
    private typealias Lifetime = ShareLoginKeyView.Lifetime
    private typealias Budget = ShareLoginKeyView.Budget

    private let day: UInt64 = 86_400_000

    // MARK: Login key terms

    func testShouldOfferEveryLifetimeWhenTheNetworkReportsNoBound() {
        let options = LoginKeyTermOptions(maxLifetimeMilliseconds: nil, maxTotalBudget: nil)
        XCTAssertEqual(options.lifetimes, Lifetime.allCases)
        XCTAssertEqual(options.budgets, Budget.allCases)
        XCTAssertFalse(options.isEmpty)
    }

    func testShouldDropLifetimesAboveTheBound() {
        let options = LoginKeyTermOptions(maxLifetimeMilliseconds: 14 * day, maxTotalBudget: nil)
        XCTAssertEqual(options.lifetimes, [.oneHour, .oneDay, .oneWeek])
        XCTAssertEqual(options.budgets, Budget.allCases)
    }

    func testShouldKeepALifetimeEqualToTheBound() {
        let options = LoginKeyTermOptions(maxLifetimeMilliseconds: 7 * day, maxTotalBudget: nil)
        XCTAssertEqual(options.lifetimes, [.oneHour, .oneDay, .oneWeek])
    }

    func testShouldDropBudgetsAboveTheBound() {
        let options = LoginKeyTermOptions(
            maxLifetimeMilliseconds: nil,
            maxTotalBudget: KeyLimitsFormatting.creditsPerDash / 20
        )
        XCTAssertEqual(options.budgets, [.milliDash, .centiDash])
        XCTAssertEqual(options.lifetimes, Lifetime.allCases)
    }

    func testShouldKeepTheDefaultWhenItIsWithinBounds() {
        let options = LoginKeyTermOptions(
            maxLifetimeMilliseconds: 14 * day,
            maxTotalBudget: 10 * KeyLimitsFormatting.creditsPerDash
        )
        XCTAssertEqual(options.lifetime(preferring: .oneDay), .oneDay)
        XCTAssertEqual(options.budget(preferring: .centiDash), .centiDash)
    }

    func testShouldFallBackToTheLongestAllowedWhenTheDefaultIsAboveTheBound() {
        let options = LoginKeyTermOptions(
            maxLifetimeMilliseconds: 2 * day,
            maxTotalBudget: KeyLimitsFormatting.creditsPerDash / 20
        )
        XCTAssertEqual(options.lifetime(preferring: .oneMonth), .oneDay)
        XCTAssertEqual(options.budget(preferring: .oneDash), .centiDash)
    }

    func testShouldOfferNothingWhenNoOptionIsWithinTheBound() {
        let options = LoginKeyTermOptions(maxLifetimeMilliseconds: 60_000, maxTotalBudget: 1)
        XCTAssertTrue(options.lifetimes.isEmpty)
        XCTAssertTrue(options.budgets.isEmpty)
        XCTAssertTrue(options.isEmpty)
        XCTAssertNil(options.lifetime(preferring: .oneDay))
        XCTAssertNil(options.budget(preferring: .centiDash))
    }

    func testShouldReadTheBoundsRustReports() {
        let bounds = ManagedPlatformWallet.TemporaryClassicalKeyBounds(
            maxLifetimeMilliseconds: 14 * day,
            maxTotalBudget: 10 * KeyLimitsFormatting.creditsPerDash
        )
        XCTAssertEqual(
            LoginKeyTermOptions(bounds),
            LoginKeyTermOptions(
                maxLifetimeMilliseconds: 14 * day,
                maxTotalBudget: 10 * KeyLimitsFormatting.creditsPerDash
            )
        )
    }

    // MARK: Bounds text

    func testShouldStateBothBounds() {
        XCTAssertEqual(
            TemporaryKeyBoundsText.sentence(
                maxLifetimeMilliseconds: 14 * day,
                maxTotalBudget: 10 * KeyLimitsFormatting.creditsPerDash
            ),
            "This network holds a temporary key (ECDSA P-384 above MEDIUM, with an expiry) to at most 14 days and 10 DASH."
        )
    }

    func testShouldStateTheOneBoundTheNetworkHas() {
        XCTAssertEqual(
            TemporaryKeyBoundsText.sentence(maxLifetimeMilliseconds: day, maxTotalBudget: nil),
            "This network holds a temporary key (ECDSA P-384 above MEDIUM, with an expiry) to at most 1 day."
        )
        XCTAssertEqual(
            TemporaryKeyBoundsText.sentence(
                maxLifetimeMilliseconds: nil,
                maxTotalBudget: KeyLimitsFormatting.creditsPerDash / 2
            ),
            "This network holds a temporary key (ECDSA P-384 above MEDIUM, with an expiry) to at most 0.5 DASH."
        )
    }

    func testShouldStateNothingWhenTheNetworkReportsNoBound() {
        XCTAssertNil(TemporaryKeyBoundsText.sentence(maxLifetimeMilliseconds: nil, maxTotalBudget: nil))
    }

    func testShouldWordALifetimeInDaysHoursAndMinutes() {
        XCTAssertEqual(TemporaryKeyBoundsText.lifetime(milliseconds: day + 12 * 3_600_000), "1 day 12 hours")
        XCTAssertEqual(TemporaryKeyBoundsText.lifetime(milliseconds: 90 * 60_000), "1 hour 30 minutes")
        XCTAssertEqual(TemporaryKeyBoundsText.lifetime(milliseconds: 59_999), "less than a minute")
    }

    func testShouldOfferExpiriesUpToTheLifetimeBound() {
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        XCTAssertEqual(
            TemporaryKeyBoundsText.latestExpiry(maxLifetimeMilliseconds: 14 * day, now: now),
            now.addingTimeInterval(14 * 86_400)
        )
        XCTAssertNil(TemporaryKeyBoundsText.latestExpiry(maxLifetimeMilliseconds: nil, now: now))
    }
}
