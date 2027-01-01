import XCTest
@testable import SwiftExampleApp

/// What the DashPay tab says while work waits for an unlock.
final class DashPayWaitingTextTests: XCTestCase {

    func testShouldSayNothingWhenNothingWaits() {
        XCTAssertNil(dashPayWaitingText(pendingOperations: 0))
    }

    /// The same words stand in the Kotlin and React Native example apps.
    func testShouldNameWhatMayWaitAndWhatUnlockDoes() {
        XCTAssertEqual(
            dashPayWaitingText(pendingOperations: 1),
            "DashPay setup is waiting: contact accounts to build, or requests from your contact code "
                + "to check. Unlock finishes it and reads the saved names and notes of contacts.")
    }

    /// The SDK counts operations: two contacts of a restored wallet are four.
    func testShouldNotPassTheNumberOfOperationsOffAsContacts() {
        let text = dashPayWaitingText(pendingOperations: 4)
        XCTAssertEqual(text, dashPayWaitingText(pendingOperations: 1))
        XCTAssertNil(text?.rangeOfCharacter(from: .decimalDigits))
    }
}
