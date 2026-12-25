import XCTest

@testable import SwiftDashSDK

/// `ManagedPlatformWallet.TemporaryClassicalKeyBounds` only carries what
/// Rust reported: each bound is the FFI value where its flag is set and
/// `nil` where it is not, whatever the value field holds.
final class TemporaryClassicalKeyBoundsTests: XCTestCase {

    func testCarriesEachBoundWhoseFlagIsSet() {
        let bounds = ManagedPlatformWallet.TemporaryClassicalKeyBounds(
            ffi: TemporaryClassicalKeyBoundsFFI(
                has_max_lifetime_ms: true,
                max_lifetime_ms: 1_209_600_000,
                has_max_total_budget: true,
                max_total_budget: 1_000_000_000_000
            )
        )

        XCTAssertEqual(bounds.maxLifetimeMilliseconds, 1_209_600_000)
        XCTAssertEqual(bounds.maxTotalBudget, 1_000_000_000_000)
    }

    func testReadsABoundWhoseFlagIsNotSetAsAbsent() {
        let bounds = ManagedPlatformWallet.TemporaryClassicalKeyBounds(
            ffi: TemporaryClassicalKeyBoundsFFI(
                has_max_lifetime_ms: false,
                max_lifetime_ms: 7,
                has_max_total_budget: false,
                max_total_budget: 9
            )
        )

        XCTAssertNil(bounds.maxLifetimeMilliseconds)
        XCTAssertNil(bounds.maxTotalBudget)
    }

    func testReadsEachBoundOnItsOwn() {
        let onlyLifetime = ManagedPlatformWallet.TemporaryClassicalKeyBounds(
            ffi: TemporaryClassicalKeyBoundsFFI(
                has_max_lifetime_ms: true,
                max_lifetime_ms: 7,
                has_max_total_budget: false,
                max_total_budget: 0
            )
        )

        XCTAssertEqual(
            onlyLifetime,
            ManagedPlatformWallet.TemporaryClassicalKeyBounds(
                maxLifetimeMilliseconds: 7,
                maxTotalBudget: nil
            )
        )
    }
}
