import SwiftDashSDK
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
        typealias Row = DashPayPaymentAddressEditorModel.Row
        XCTAssertFalse(DashPayPaymentAddressEditorModel.setsAddress([.core: Row(), .platform: Row(), .shielded: Row()]))
        XCTAssertFalse(DashPayPaymentAddressEditorModel.setsAddress([.core: Row(mode: .remove)]))
        for kind in DashPayPaymentAddressKind.allCases {
            var rows: [DashPayPaymentAddressKind: Row] = [.core: Row(), .platform: Row(), .shielded: Row()]
            rows[kind] = Row(mode: .set)
            XCTAssertTrue(DashPayPaymentAddressEditorModel.setsAddress(rows), "\(kind)")
        }
    }

    /// Set is refused until the wallet's network is known, so the row stays on
    /// Keep and an otherwise empty form still offers no Create.
    @MainActor
    func testShouldNotCountAPaymentAddressThatCannotBeSetYet() {
        let model = DashPayPaymentAddressEditorModel(existing: nil)
        model.setMode(.set, for: .core)
        XCTAssertEqual(model.row(.core).mode, .keep)
        XCTAssertFalse(model.setsAddress)
    }
}
