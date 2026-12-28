import Foundation
import XCTest
@testable import SwiftDashSDK

/// `ManagedPlatformWallet.giveUpClearsMainName` asks Rust's rule, with no
/// wallet and no network.
final class DpnsNameGiveUpMainNameTests: XCTestCase {
    func testThePickClearsWhenItNamesTheSameNormalizedName() throws {
        XCTAssertTrue(try ManagedPlatformWallet.giveUpClearsMainName(
            mainName: "Alice", givenUpName: "alice.dash"))
        XCTAssertTrue(try ManagedPlatformWallet.giveUpClearsMainName(
            mainName: "alice.dash", givenUpName: "Alice"))
        // Homograph-normalized: "Alice" and "a11ce" are one DPNS name
        XCTAssertTrue(try ManagedPlatformWallet.giveUpClearsMainName(
            mainName: "a11ce.dash", givenUpName: "Alice"))
    }

    func testAnotherNameDoesNotClearThePick() throws {
        XCTAssertFalse(try ManagedPlatformWallet.giveUpClearsMainName(
            mainName: "bob", givenUpName: "alice"))
    }

    func testNoPickOrAnEmptyLabelNamesNothing() throws {
        XCTAssertFalse(try ManagedPlatformWallet.giveUpClearsMainName(
            mainName: nil, givenUpName: "alice"))
        XCTAssertFalse(try ManagedPlatformWallet.giveUpClearsMainName(
            mainName: "", givenUpName: "alice"))
        XCTAssertFalse(try ManagedPlatformWallet.giveUpClearsMainName(
            mainName: ".dash", givenUpName: "alice"))
    }

    func testANameHoldingANulIsRefusedNotCutShort() {
        // Cut at the NUL, both would read "alice" and match
        for (main, givenUp) in [("alice\u{0}bob", "alice"), ("alice", "alice\u{0}bob")] {
            XCTAssertThrowsError(try ManagedPlatformWallet.giveUpClearsMainName(
                mainName: main, givenUpName: givenUp)) { error in
                guard case PlatformWalletError.invalidParameter = error else {
                    return XCTFail("expected PlatformWalletError.invalidParameter, got \(error)")
                }
            }
        }
    }
}
