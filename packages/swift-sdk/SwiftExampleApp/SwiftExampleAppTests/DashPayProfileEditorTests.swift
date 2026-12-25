import XCTest
@testable import SwiftExampleApp

/// Create stays off while a new DashPay profile has no field (TEST_PLAN DP-04).
final class DashPayProfileEditorTests: XCTestCase {
    @MainActor
    func testShouldCountANewProfileAsEmptyUntilAFieldIsFilled() {
        XCTAssertFalse(DashPayProfileEditorView.hasContent(texts: ["", "", ""], setsPaymentAddress: false))
        XCTAssertFalse(
            DashPayProfileEditorView.hasContent(texts: [" ", "\n", ""], setsPaymentAddress: false),
            "whitespace is not sent"
        )
        for filled in 0..<3 {
            var texts = ["", "", ""]
            texts[filled] = "a"
            XCTAssertTrue(DashPayProfileEditorView.hasContent(texts: texts, setsPaymentAddress: false))
        }
        XCTAssertTrue(
            DashPayProfileEditorView.hasContent(texts: ["", "", ""], setsPaymentAddress: true),
            "a payment address alone is a profile"
        )
    }

    @MainActor
    func testShouldSeeAPaymentAddressRowSetToSet() {
        let model = DashPayPaymentAddressEditorModel(existing: nil)
        XCTAssertFalse(model.setsAddress)
        model.setMode(.set, for: .core)
        XCTAssertTrue(model.setsAddress)
        model.setMode(.keep, for: .core)
        XCTAssertFalse(model.setsAddress)
    }
}
